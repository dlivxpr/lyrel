//! OpenAI speech provider reusing the daemon's proxy-routed, redirect-refusing HTTP client.
//!
//! Security invariants:
//! - Zero hardcoded API keys; resolved dynamically from [`SpeechConfigResolver`].
//! - All outbound HTTP requests route through [`UsageHttpClient`] (honors [`ProxyConfig`],
//!   refuses `301/302/303/307/308` redirects to prevent `Authorization` header leakage).
//! - API keys and raw PCM audio bytes are strictly redacted from every error message.

use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

use crate::proxy::ProxyConfig;
use crate::speech::audio::{encode_pcm16_mono_wav, resample_pcm16le_mono};
use crate::speech::config::{Resolvable, SpeechConfigResolver, SpeechProviderKind};
use crate::speech::provider::{
    SpeechError, SpeechFuture, SpeechProvider, SttRequest, SttResult, TtsRequest, TtsResult,
    redact_secret,
};
use crate::usage::http::{UsageHttpClient, UsageHttpError, UsageHttpMethod, UsageHttpRequest};

/// Default OpenAI TTS raw PCM output sample rate (`24 kHz` per OpenAI Audio API spec).
const OPENAI_TTS_PCM_SAMPLE_RATE: u32 = 24_000;

/// Maximum TTS response body size accepted from OpenAI (`8 MiB`).
const MAX_TTS_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

/// Default request timeout for OpenAI speech API calls (`30s`).
const OPENAI_SPEECH_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Deserialize)]
struct OpenAiTranscriptionResponse {
    text: String,
    #[serde(default)]
    language: Option<String>,
}

/// Cloud speech provider backed by OpenAI-compatible `/audio/transcriptions` and `/audio/speech`.
pub struct OpenAiSpeechProvider {
    config: Arc<SpeechConfigResolver>,
    http: UsageHttpClient,
}

impl OpenAiSpeechProvider {
    /// Creates a provider sharing the daemon's hot-switchable config resolver and outbound proxy.
    pub fn new(config: Arc<SpeechConfigResolver>, proxy: ProxyConfig) -> Self {
        Self {
            config,
            http: UsageHttpClient::new(proxy),
        }
    }

    /// Returns the daemon [`ProxyConfig`] bound to this provider's HTTP client.
    pub fn proxy_config(&self) -> &ProxyConfig {
        self.http.proxy_config()
    }
}

fn is_official_openai_base_url(base_url: &str) -> bool {
    let trimmed = base_url.trim().trim_end_matches('/').to_ascii_lowercase();
    trimmed == "https://api.openai.com/v1"
        || trimmed == "https://api.openai.com"
        || trimmed.starts_with("https://api.openai.com/")
}

fn extract_openai_error_detail(body: &[u8]) -> Option<String> {
    let parsed: serde_json::Value = serde_json::from_slice(body).ok()?;
    let msg = parsed
        .get("error")
        .and_then(|e| e.get("message"))
        .and_then(|m| m.as_str())
        .or_else(|| parsed.get("message").and_then(|m| m.as_str()))?;
    let trimmed = msg.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

impl SpeechProvider for OpenAiSpeechProvider {
    fn kind(&self) -> SpeechProviderKind {
        SpeechProviderKind::OpenAi
    }

    fn transcribe<'a>(
        &'a self,
        req: SttRequest,
    ) -> SpeechFuture<'a, Result<SttResult, SpeechError>> {
        Box::pin(async move {
            let cfg = self.config.resolve();
            let api_key = cfg
                .openai_api_key
                .as_deref()
                .map(str::trim)
                .filter(|k| !k.is_empty());
            if api_key.is_none() && is_official_openai_base_url(&cfg.openai_base_url) {
                return Err(SpeechError::fatal(
                    "missing_api_key",
                    "OpenAI API key is not configured for speech provider",
                ));
            }

            let wav_bytes =
                encode_pcm16_mono_wav(req.sample_rate, &req.audio_pcm16le).map_err(|err| {
                    SpeechError::fatal(err.code(), format!("invalid audio input: {err}"))
                })?;

            let boundary = format!("lyrel-speech-{}", Uuid::new_v4().simple());
            let body = build_transcription_multipart(
                &boundary,
                &cfg.openai_stt_model,
                req.language.as_deref(),
                req.prompt.as_deref(),
                &wav_bytes,
            );
            let url = format!(
                "{}/audio/transcriptions",
                cfg.openai_base_url.trim_end_matches('/')
            );

            let mut headers = Vec::with_capacity(2);
            if let Some(key) = api_key {
                headers.push(("Authorization".to_owned(), format!("Bearer {key}")));
            }
            headers.push((
                "Content-Type".to_owned(),
                format!("multipart/form-data; boundary={boundary}"),
            ));

            let http_req = UsageHttpRequest {
                method: UsageHttpMethod::Post,
                url,
                headers,
                body: Some(body),
                timeout: OPENAI_SPEECH_TIMEOUT,
                max_response_bytes: 2 * 1024 * 1024,
            };

            let resp = self
                .http
                .send(http_req)
                .await
                .map_err(|err| map_http_error(err, api_key))?;

            if !(200..300).contains(&resp.status) {
                let detail = extract_openai_error_detail(&resp.body);
                let raw_msg = match detail {
                    Some(msg) => format!(
                        "OpenAI transcription failed with HTTP {}: {msg}",
                        resp.status
                    ),
                    None => format!("OpenAI transcription failed with HTTP {}", resp.status),
                };
                return Err(SpeechError::retryable(
                    "openai_http_error",
                    redact_secret(&raw_msg, api_key),
                ));
            }

            let parsed: OpenAiTranscriptionResponse =
                serde_json::from_slice(&resp.body).map_err(|_| {
                    SpeechError::retryable(
                        "openai_invalid_response",
                        "OpenAI transcription returned invalid JSON",
                    )
                })?;

            Ok(SttResult {
                text: parsed.text,
                language: parsed.language,
                provider: SpeechProviderKind::OpenAi,
            })
        })
    }

    fn synthesize<'a>(
        &'a self,
        req: TtsRequest,
    ) -> SpeechFuture<'a, Result<TtsResult, SpeechError>> {
        Box::pin(async move {
            let cfg = self.config.resolve();
            let api_key = cfg
                .openai_api_key
                .as_deref()
                .map(str::trim)
                .filter(|k| !k.is_empty());
            if api_key.is_none() && is_official_openai_base_url(&cfg.openai_base_url) {
                return Err(SpeechError::fatal(
                    "missing_api_key",
                    "OpenAI API key is not configured for speech provider",
                ));
            }

            let voice = req
                .voice
                .as_deref()
                .filter(|v| !v.trim().is_empty())
                .unwrap_or(&cfg.openai_tts_voice);
            let payload = json!({
                "model": cfg.openai_tts_model,
                "input": req.text,
                "voice": voice,
                "response_format": "pcm",
            });
            let body = serde_json::to_vec(&payload).map_err(|err| {
                SpeechError::fatal(
                    "openai_encode_error",
                    format!("failed encoding OpenAI TTS payload: {err}"),
                )
            })?;
            let url = format!("{}/audio/speech", cfg.openai_base_url.trim_end_matches('/'));

            let mut headers = Vec::with_capacity(2);
            if let Some(key) = api_key {
                headers.push(("Authorization".to_owned(), format!("Bearer {key}")));
            }
            headers.push(("Content-Type".to_owned(), "application/json".to_owned()));

            let http_req = UsageHttpRequest {
                method: UsageHttpMethod::Post,
                url,
                headers,
                body: Some(body),
                timeout: OPENAI_SPEECH_TIMEOUT,
                max_response_bytes: MAX_TTS_RESPONSE_BYTES,
            };

            let resp = self
                .http
                .send(http_req)
                .await
                .map_err(|err| map_http_error(err, api_key))?;

            if !(200..300).contains(&resp.status) {
                let detail = extract_openai_error_detail(&resp.body);
                let raw_msg = match detail {
                    Some(msg) => format!(
                        "OpenAI speech synthesis failed with HTTP {}: {msg}",
                        resp.status
                    ),
                    None => {
                        format!("OpenAI speech synthesis failed with HTTP {}", resp.status)
                    }
                };
                return Err(SpeechError::retryable(
                    "openai_http_error",
                    redact_secret(&raw_msg, api_key),
                ));
            }

            let target_rate = if req.sample_rate > 0 {
                req.sample_rate
            } else {
                OPENAI_TTS_PCM_SAMPLE_RATE
            };
            let audio_pcm16le =
                resample_pcm16le_mono(&resp.body, OPENAI_TTS_PCM_SAMPLE_RATE, target_rate)
                    .map_err(|err| {
                        SpeechError::retryable(
                            "openai_invalid_audio",
                            format!("OpenAI returned invalid PCM payload: {err}"),
                        )
                    })?;

            Ok(TtsResult {
                audio_pcm16le,
                sample_rate: target_rate,
                format: format!("audio/pcm;rate={target_rate};bits=16"),
                provider: SpeechProviderKind::OpenAi,
            })
        })
    }
}

fn map_http_error(err: UsageHttpError, api_key: Option<&str>) -> SpeechError {
    let msg = redact_secret(&err.sanitized_message(), api_key);
    match err {
        UsageHttpError::RedirectRefused { .. } => {
            SpeechError::fatal("openai_redirect_refused", msg)
        }
        UsageHttpError::Timeout => SpeechError::retryable("openai_timeout", msg),
        UsageHttpError::InvalidUrl | UsageHttpError::InvalidHeader => {
            SpeechError::fatal("openai_invalid_request", msg)
        }
        UsageHttpError::Proxy(_) => SpeechError::retryable("openai_proxy_error", msg),
        UsageHttpError::Transport(_) => SpeechError::retryable("openai_transport_error", msg),
        UsageHttpError::InvalidResponse(_) => {
            SpeechError::retryable("openai_invalid_response", msg)
        }
    }
}

fn build_transcription_multipart(
    boundary: &str,
    model: &str,
    language: Option<&str>,
    prompt: Option<&str>,
    wav_bytes: &[u8],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(wav_bytes.len() + 512);
    push_text_part(&mut out, boundary, "model", model);
    if let Some(lang) = language.map(str::trim).filter(|s| !s.is_empty()) {
        push_text_part(&mut out, boundary, "language", lang);
    }
    if let Some(p) = prompt.map(str::trim).filter(|s| !s.is_empty()) {
        push_text_part(&mut out, boundary, "prompt", p);
    }
    out.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    out.extend_from_slice(
        b"Content-Disposition: form-data; name=\"file\"; filename=\"audio.wav\"\r\n",
    );
    out.extend_from_slice(b"Content-Type: audio/wav\r\n\r\n");
    out.extend_from_slice(wav_bytes);
    out.extend_from_slice(b"\r\n");
    out.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    out
}

fn push_text_part(out: &mut Vec<u8>, boundary: &str, name: &str, value: &str) {
    out.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    out.extend_from_slice(
        format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n").as_bytes(),
    );
}

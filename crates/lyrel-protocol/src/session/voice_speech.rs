//! Voice, dictation, and local speech Session RPC domain (`11` inbound / `13` outbound).

use serde::{Deserialize, Serialize};

use crate::validation::WireDecodeError;

/// Exact Paseo `v0.22.4` inbound wire tags owned by [`VoiceSpeechInbound`].
pub const INBOUND_TAGS: &[&str] = &[
    "voice_audio_chunk",
    "audio_played",
    "abort_request",
    "set_voice_mode",
    "dictation_stream_start",
    "dictation_stream_chunk",
    "dictation_stream_finish",
    "dictation_stream_cancel",
    "speech.local_models.list.request",
    "speech.local_models.download.request",
    "speech.local_models.delete.request",
];

/// Exact Paseo `v0.22.4` outbound wire tags owned by [`VoiceSpeechOutbound`].
pub const OUTBOUND_TAGS: &[&str] = &[
    "assistant_chunk",
    "audio_output",
    "transcription_result",
    "voice_input_state",
    "dictation_stream_ack",
    "dictation_stream_finish_accepted",
    "dictation_stream_partial",
    "dictation_stream_final",
    "dictation_stream_error",
    "set_voice_mode_response",
    "speech.local_models.list.response",
    "speech.local_models.download.response",
    "speech.local_models.delete.response",
];

/// Request payload for `voice_audio_chunk`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceAudioChunkRequest {
    /// Base64-encoded audio chunk.
    pub audio: String,
    /// Audio MIME/format descriptor.
    pub format: String,
    /// Whether this chunk ends the utterance.
    pub is_last: bool,
}

/// Request payload for `audio_played`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioPlayedRequest {
    /// Audio playback item identifier.
    pub id: String,
}

/// Request payload for `set_voice_mode`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetVoiceModeRequest {
    /// Whether voice mode is enabled.
    pub enabled: bool,
    /// Optional target agent identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    /// Optional correlating request identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

/// Request payload for `dictation_stream_start`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DictationStreamStartRequest {
    /// Dictation stream identifier.
    pub dictation_id: String,
    /// Audio format string (e.g. `"audio/pcm;rate=16000;bits=16"`).
    pub format: String,
    /// Optional contextual prompt (workspace, files, domain terms) to guide transcription.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcription_prompt: Option<String>,
}

/// Request payload for `dictation_stream_chunk`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DictationStreamChunkRequest {
    /// Dictation stream identifier.
    pub dictation_id: String,
    /// Zero-based chunk sequence number.
    pub seq: u64,
    /// Base64-encoded audio chunk.
    pub audio: String,
    /// Audio format string.
    pub format: String,
}

/// Request payload for `dictation_stream_finish`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DictationStreamFinishRequest {
    /// Dictation stream identifier.
    pub dictation_id: String,
    /// Final chunk sequence number.
    pub final_seq: u64,
}

/// Request payload for `dictation_stream_cancel`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DictationStreamCancelRequest {
    /// Dictation stream identifier.
    pub dictation_id: String,
}

/// Request payload for `speech.local_models.list.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpeechLocalModelsListRequest {
    /// Correlating request identifier.
    pub request_id: String,
}

/// Request payload for `speech.local_models.download.request` and `delete.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpeechLocalModelActionRequest {
    /// Correlating request identifier.
    pub request_id: String,
    /// Local speech model identifier.
    pub model_id: String,
}

/// Inbound Session RPC variants for the `VoiceSpeech` domain (`11` variants).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type")]
pub enum VoiceSpeechInbound {
    /// `voice_audio_chunk`
    #[serde(rename = "voice_audio_chunk")]
    VoiceAudioChunk(VoiceAudioChunkRequest),
    /// `audio_played`
    #[serde(rename = "audio_played")]
    AudioPlayed(AudioPlayedRequest),
    /// `abort_request`
    #[serde(rename = "abort_request")]
    AbortRequest,
    /// `set_voice_mode`
    #[serde(rename = "set_voice_mode")]
    SetVoiceMode(SetVoiceModeRequest),
    /// `dictation_stream_start`
    #[serde(rename = "dictation_stream_start")]
    DictationStreamStart(DictationStreamStartRequest),
    /// `dictation_stream_chunk`
    #[serde(rename = "dictation_stream_chunk")]
    DictationStreamChunk(DictationStreamChunkRequest),
    /// `dictation_stream_finish`
    #[serde(rename = "dictation_stream_finish")]
    DictationStreamFinish(DictationStreamFinishRequest),
    /// `dictation_stream_cancel`
    #[serde(rename = "dictation_stream_cancel")]
    DictationStreamCancel(DictationStreamCancelRequest),
    /// `speech.local_models.list.request`
    #[serde(rename = "speech.local_models.list.request")]
    SpeechLocalModelsListRequest(SpeechLocalModelsListRequest),
    /// `speech.local_models.download.request`
    #[serde(rename = "speech.local_models.download.request")]
    SpeechLocalModelsDownloadRequest(SpeechLocalModelActionRequest),
    /// `speech.local_models.delete.request`
    #[serde(rename = "speech.local_models.delete.request")]
    SpeechLocalModelsDeleteRequest(SpeechLocalModelActionRequest),
}

impl VoiceSpeechInbound {
    /// Returns the exact wire `"type"` tag for this message.
    pub const fn wire_type(&self) -> &'static str {
        match self {
            Self::VoiceAudioChunk(_) => "voice_audio_chunk",
            Self::AudioPlayed(_) => "audio_played",
            Self::AbortRequest => "abort_request",
            Self::SetVoiceMode(_) => "set_voice_mode",
            Self::DictationStreamStart(_) => "dictation_stream_start",
            Self::DictationStreamChunk(_) => "dictation_stream_chunk",
            Self::DictationStreamFinish(_) => "dictation_stream_finish",
            Self::DictationStreamCancel(_) => "dictation_stream_cancel",
            Self::SpeechLocalModelsListRequest(_) => "speech.local_models.list.request",
            Self::SpeechLocalModelsDownloadRequest(_) => "speech.local_models.download.request",
            Self::SpeechLocalModelsDeleteRequest(_) => "speech.local_models.delete.request",
        }
    }
}

/// Closed voice session input/turn state emitted via `voice_input_state`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceInputStateKind {
    /// Voice input is idle / inactive.
    Idle,
    /// Microphone is active and awaiting or capturing user speech.
    Listening,
    /// User speech ended and the daemon/agent is processing the turn.
    Thinking,
    /// Assistant TTS audio output is actively playing.
    Speaking,
    /// Active assistant speech was interrupted (barge-in or abort).
    Interrupted,
}

/// Category of a local `sherpa-onnx` speech model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalSpeechModelKind {
    /// Speech-to-text model (e.g. Parakeet STT).
    Stt,
    /// Text-to-speech model (e.g. Sherpa TTS).
    Tts,
    /// Voice activity detection model (e.g. Silero VAD).
    Vad,
}

/// Download/availability state for a local speech model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalSpeechModelStatus {
    /// Model is not yet downloaded locally.
    NotDownloaded,
    /// Model download is in progress.
    Downloading,
    /// Model is downloaded and ready for inference.
    Ready,
    /// Model download or validation failed.
    Error,
}

/// Metadata describing a local speech model entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalSpeechModelInfo {
    /// Stable model identifier.
    pub id: String,
    /// Human-readable display name.
    pub name: String,
    /// Model role (`stt`, `tts`, or `vad`).
    pub kind: LocalSpeechModelKind,
    /// Current availability state.
    pub status: LocalSpeechModelStatus,
    /// Expected or actual size on disk in bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
    /// Download progress percentage (`0..=100`) when downloading.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<u8>,
    /// Optional error message when `status` is `error`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Payload for `assistant_chunk`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssistantChunkPayload {
    /// Text chunk emitted by the voice assistant.
    pub text: String,
    /// Whether this chunk completes the assistant turn.
    #[serde(default)]
    pub is_final: bool,
    /// Optional associated agent identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
}

/// Payload for `audio_output`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioOutputPayload {
    /// Unique audio playback item identifier echoed by `audio_played`.
    pub id: String,
    /// Base64-encoded audio payload.
    pub audio: String,
    /// Audio MIME/format descriptor (e.g. `"audio/pcm;rate=16000;bits=16"`).
    pub format: String,
    /// Whether this chunk ends the current spoken response.
    #[serde(default)]
    pub is_last: bool,
}

/// Payload for `transcription_result`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptionResultPayload {
    /// Recognized transcript text.
    pub text: String,
    /// Optional associated agent identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    /// Whether this transcription result is final.
    #[serde(default)]
    pub is_final: bool,
}

/// Payload for `voice_input_state`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceInputStatePayload {
    /// Current voice input/turn state.
    pub state: VoiceInputStateKind,
    /// Optional associated agent identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    /// Optional human-readable detail (e.g. interruption reason).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Payload for `dictation_stream_ack`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DictationStreamAckPayload {
    /// Dictation stream identifier.
    pub dictation_id: String,
    /// Highest contiguous chunk sequence number acknowledged by the daemon (`-1` before chunk 0).
    pub ack_seq: i64,
}

/// Payload for `dictation_stream_finish_accepted`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DictationStreamFinishAcceptedPayload {
    /// Dictation stream identifier.
    pub dictation_id: String,
    /// Dynamic timeout ceiling in milliseconds calculated for finalization.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
}

/// Payload for `dictation_stream_partial`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DictationStreamPartialPayload {
    /// Dictation stream identifier.
    pub dictation_id: String,
    /// Partial transcript accumulated so far.
    pub text: String,
}

/// Payload for `dictation_stream_final`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DictationStreamFinalPayload {
    /// Dictation stream identifier.
    pub dictation_id: String,
    /// Final committed transcript text.
    pub text: String,
}

/// Payload for `dictation_stream_error`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DictationStreamErrorPayload {
    /// Dictation stream identifier.
    pub dictation_id: String,
    /// Stable error code.
    pub code: String,
    /// Human-readable error message.
    pub message: String,
    /// Previously committed partial transcript preserved on failure, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub committed_text: Option<String>,
    /// Whether the client can retry or resume.
    #[serde(default)]
    pub retryable: bool,
}

/// Payload for `set_voice_mode_response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetVoiceModeResponsePayload {
    /// Whether voice mode is now enabled.
    pub enabled: bool,
    /// Optional correlating request identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    /// Optional target agent identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    /// Optional stable error code when rejected (e.g. voice mode disabled or model missing).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    /// Optional error message when rejected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Payload for `speech.local_models.list.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpeechLocalModelsListResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Known local speech models and their states.
    pub models: Vec<LocalSpeechModelInfo>,
    /// Optional error message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Payload for `speech.local_models.download.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpeechLocalModelDownloadResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Target model identifier.
    pub model_id: String,
    /// Whether the download completed successfully.
    pub ok: bool,
    /// Updated model descriptor when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<LocalSpeechModelInfo>,
    /// Optional error message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Payload for `speech.local_models.delete.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpeechLocalModelDeleteResponsePayload {
    /// Correlating request identifier.
    pub request_id: String,
    /// Target model identifier.
    pub model_id: String,
    /// Whether the model was deleted successfully.
    pub ok: bool,
    /// Optional error message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Outbound Session RPC variants for the `VoiceSpeech` domain (`13` variants).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type")]
pub enum VoiceSpeechOutbound {
    /// `assistant_chunk`
    #[serde(rename = "assistant_chunk")]
    AssistantChunk {
        /// Chunk payload.
        payload: AssistantChunkPayload,
    },
    /// `audio_output`
    #[serde(rename = "audio_output")]
    AudioOutput {
        /// Audio output payload.
        payload: AudioOutputPayload,
    },
    /// `transcription_result`
    #[serde(rename = "transcription_result")]
    TranscriptionResult {
        /// Transcription payload.
        payload: TranscriptionResultPayload,
    },
    /// `voice_input_state`
    #[serde(rename = "voice_input_state")]
    VoiceInputState {
        /// Input state payload.
        payload: VoiceInputStatePayload,
    },
    /// `dictation_stream_ack`
    #[serde(rename = "dictation_stream_ack")]
    DictationStreamAck {
        /// Ack payload.
        payload: DictationStreamAckPayload,
    },
    /// `dictation_stream_finish_accepted`
    #[serde(rename = "dictation_stream_finish_accepted")]
    DictationStreamFinishAccepted {
        /// Accepted payload.
        payload: DictationStreamFinishAcceptedPayload,
    },
    /// `dictation_stream_partial`
    #[serde(rename = "dictation_stream_partial")]
    DictationStreamPartial {
        /// Partial transcript payload.
        payload: DictationStreamPartialPayload,
    },
    /// `dictation_stream_final`
    #[serde(rename = "dictation_stream_final")]
    DictationStreamFinal {
        /// Final transcript payload.
        payload: DictationStreamFinalPayload,
    },
    /// `dictation_stream_error`
    #[serde(rename = "dictation_stream_error")]
    DictationStreamError {
        /// Error payload.
        payload: DictationStreamErrorPayload,
    },
    /// `set_voice_mode_response`
    #[serde(rename = "set_voice_mode_response")]
    SetVoiceModeResponse {
        /// Response payload.
        payload: SetVoiceModeResponsePayload,
    },
    /// `speech.local_models.list.response`
    #[serde(rename = "speech.local_models.list.response")]
    SpeechLocalModelsListResponse {
        /// Response payload.
        payload: SpeechLocalModelsListResponsePayload,
    },
    /// `speech.local_models.download.response`
    #[serde(rename = "speech.local_models.download.response")]
    SpeechLocalModelsDownloadResponse {
        /// Response payload.
        payload: SpeechLocalModelDownloadResponsePayload,
    },
    /// `speech.local_models.delete.response`
    #[serde(rename = "speech.local_models.delete.response")]
    SpeechLocalModelsDeleteResponse {
        /// Response payload.
        payload: SpeechLocalModelDeleteResponsePayload,
    },
}

impl VoiceSpeechOutbound {
    /// Returns the exact wire `"type"` tag for this message.
    pub const fn wire_type(&self) -> &'static str {
        match self {
            Self::AssistantChunk { .. } => "assistant_chunk",
            Self::AudioOutput { .. } => "audio_output",
            Self::TranscriptionResult { .. } => "transcription_result",
            Self::VoiceInputState { .. } => "voice_input_state",
            Self::DictationStreamAck { .. } => "dictation_stream_ack",
            Self::DictationStreamFinishAccepted { .. } => "dictation_stream_finish_accepted",
            Self::DictationStreamPartial { .. } => "dictation_stream_partial",
            Self::DictationStreamFinal { .. } => "dictation_stream_final",
            Self::DictationStreamError { .. } => "dictation_stream_error",
            Self::SetVoiceModeResponse { .. } => "set_voice_mode_response",
            Self::SpeechLocalModelsListResponse { .. } => "speech.local_models.list.response",
            Self::SpeechLocalModelsDownloadResponse { .. } => {
                "speech.local_models.download.response"
            }
            Self::SpeechLocalModelsDeleteResponse { .. } => "speech.local_models.delete.response",
        }
    }
}

#[derive(Deserialize)]
struct PayloadWrapper<T> {
    payload: T,
}

fn parse<T: serde::de::DeserializeOwned>(raw_json: &str) -> Result<T, WireDecodeError> {
    serde_json::from_str(raw_json).map_err(|err| WireDecodeError::malformed(err.to_string()))
}

pub(super) fn decode_inbound(
    tag: &str,
    raw_json: &str,
) -> Result<Option<VoiceSpeechInbound>, WireDecodeError> {
    let msg = match tag {
        "voice_audio_chunk" => VoiceSpeechInbound::VoiceAudioChunk(parse(raw_json)?),
        "audio_played" => VoiceSpeechInbound::AudioPlayed(parse(raw_json)?),
        "abort_request" => VoiceSpeechInbound::AbortRequest,
        "set_voice_mode" => VoiceSpeechInbound::SetVoiceMode(parse(raw_json)?),
        "dictation_stream_start" => VoiceSpeechInbound::DictationStreamStart(parse(raw_json)?),
        "dictation_stream_chunk" => VoiceSpeechInbound::DictationStreamChunk(parse(raw_json)?),
        "dictation_stream_finish" => VoiceSpeechInbound::DictationStreamFinish(parse(raw_json)?),
        "dictation_stream_cancel" => VoiceSpeechInbound::DictationStreamCancel(parse(raw_json)?),
        "speech.local_models.list.request" => {
            VoiceSpeechInbound::SpeechLocalModelsListRequest(parse(raw_json)?)
        }
        "speech.local_models.download.request" => {
            VoiceSpeechInbound::SpeechLocalModelsDownloadRequest(parse(raw_json)?)
        }
        "speech.local_models.delete.request" => {
            VoiceSpeechInbound::SpeechLocalModelsDeleteRequest(parse(raw_json)?)
        }
        _ => return Ok(None),
    };
    Ok(Some(msg))
}

pub(super) fn decode_outbound(
    tag: &str,
    raw_json: &str,
) -> Result<Option<VoiceSpeechOutbound>, WireDecodeError> {
    let msg = match tag {
        "assistant_chunk" => VoiceSpeechOutbound::AssistantChunk {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "audio_output" => VoiceSpeechOutbound::AudioOutput {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "transcription_result" => VoiceSpeechOutbound::TranscriptionResult {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "voice_input_state" => VoiceSpeechOutbound::VoiceInputState {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "dictation_stream_ack" => VoiceSpeechOutbound::DictationStreamAck {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "dictation_stream_finish_accepted" => VoiceSpeechOutbound::DictationStreamFinishAccepted {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "dictation_stream_partial" => VoiceSpeechOutbound::DictationStreamPartial {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "dictation_stream_final" => VoiceSpeechOutbound::DictationStreamFinal {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "dictation_stream_error" => VoiceSpeechOutbound::DictationStreamError {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "set_voice_mode_response" => VoiceSpeechOutbound::SetVoiceModeResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "speech.local_models.list.response" => VoiceSpeechOutbound::SpeechLocalModelsListResponse {
            payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
        },
        "speech.local_models.download.response" => {
            VoiceSpeechOutbound::SpeechLocalModelsDownloadResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        "speech.local_models.delete.response" => {
            VoiceSpeechOutbound::SpeechLocalModelsDeleteResponse {
                payload: parse::<PayloadWrapper<_>>(raw_json)?.payload,
            }
        }
        _ => return Ok(None),
    };
    Ok(Some(msg))
}

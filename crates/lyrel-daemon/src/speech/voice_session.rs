//! Realtime Voice session manager, `TurnDetectionSession` (VAD), barge-in cancellation,
//! and bidirectional **Agent session** Timeline synchronization.
//!
//! Security & privacy invariants:
//! - Never logs API keys or raw PCM audio bytes.
//! - Rejects `set_voice_mode(enabled: true)` explicitly with stable error codes when
//!   `voice_mode_enabled` is `false` or any required local model is missing.
//! - Triggers immediate **Barge-in** cancellation (`CancellationToken::cancel`) on VAD
//!   `speech_started` or `abort_request`, clearing pending playback IDs and checking
//!   cancellation before emitting every `audio_output` chunk.
//! - Cleans up all active session state and running turn tasks on `set_voice_mode(false)`
//!   or WebSocket disconnect (`detach_source`).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use lyrel_protocol::session::voice_speech::{
    AssistantChunkPayload, AudioOutputPayload, AudioPlayedRequest, SetVoiceModeRequest,
    SetVoiceModeResponsePayload, TranscriptionResultPayload, VoiceAudioChunkRequest,
    VoiceInputStateKind, VoiceInputStatePayload, VoiceSpeechInbound, VoiceSpeechOutbound,
};

use crate::agent_manager::{AgentManager, CreateAgentInput};
use crate::agent_types::{ToolPolicy, UnmatchedToolPolicy};
use crate::http_server::SharedDaemonState;
use crate::owned_subscriptions::SourceId;
use crate::speech::SpeechService;
use crate::speech::audio::{
    DEFAULT_SAMPLE_RATE_HZ, chunk_buffer, parse_pcm_rate_from_format, resample_pcm16le_mono,
};
use crate::speech::config::{Resolvable, SpeechProviderKind};
use crate::speech::provider::{
    SpeechError, SttRequest, TtsRequest, TurnDetectionProvider, VadEvent, VadStepRequest,
};
use crate::ws_transport::OutboundSender;

/// Outbound TTS PCM16LE mono chunk size (`3200` bytes = `100 ms` at `16 kHz`).
pub const TTS_OUTPUT_CHUNK_BYTES: usize = 3_200;

/// Maximum decoded byte size allowed for a single inbound voice audio chunk (`4 MiB`).
pub const MAX_VOICE_CHUNK_RAW_BYTES: usize = 4 * 1024 * 1024;

/// Maximum total buffered utterance audio retained per active voice session (`32 MiB`).
pub const MAX_VOICE_SPEECH_BUFFER_BYTES: usize = 32 * 1024 * 1024;

/// Canonical wire error code when `voice_mode_enabled` is `false`.
pub const ERR_VOICE_MODE_DISABLED: &str = "voice_mode_disabled";

/// Canonical wire error code when one or more required local speech models are missing.
pub const ERR_MISSING_LOCAL_MODELS: &str = "missing_local_models";

/// Canonical wire error code when audio/abort arrives with no active voice session.
pub const ERR_VOICE_SESSION_INACTIVE: &str = "voice_session_inactive";

/// Canonical wire error code when base64 audio payload cannot be decoded.
pub const ERR_INVALID_AUDIO_PAYLOAD: &str = "invalid_audio_payload";

/// Canonical wire error code when a single inbound voice audio chunk exceeds size bounds.
pub const ERR_CHUNK_TOO_LARGE: &str = "chunk_too_large";

/// Canonical wire error code when the active voice utterance buffer exceeds memory bounds.
pub const ERR_BUFFER_OVERFLOW: &str = "buffer_overflow";

/// Canonical wire error code when creating the hidden voice background agent fails.
pub const ERR_VOICE_AGENT_CREATE_FAILED: &str = "voice_agent_create_failed";

/// Discrete turn-detection event emitted by [`TurnDetectionSession`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnDetectionEvent {
    /// Speech onset detected (triggers barge-in while output is active).
    SpeechStarted,
    /// Speech offset detected (commits buffered utterance).
    SpeechStopped,
    /// Recoverable turn-detection error.
    Error {
        /// Stable machine-readable error code.
        code: &'static str,
        /// Redacted human-readable diagnostic message.
        message: String,
    },
}

/// Stateful VAD wrapper requiring PCM16LE mono resampled to `target_sample_rate`.
pub struct TurnDetectionSession {
    provider: Arc<dyn TurnDetectionProvider>,
    target_sample_rate: u32,
    needs_reset: bool,
    session_key: Option<String>,
}

impl TurnDetectionSession {
    /// Creates a new turn-detection session normalizing input to `DEFAULT_SAMPLE_RATE_HZ`.
    pub fn new(provider: Arc<dyn TurnDetectionProvider>) -> Self {
        Self {
            provider,
            target_sample_rate: DEFAULT_SAMPLE_RATE_HZ,
            needs_reset: true,
            session_key: None,
        }
    }

    /// Creates a session normalizing input to a custom positive `target_sample_rate`.
    pub fn with_sample_rate(
        provider: Arc<dyn TurnDetectionProvider>,
        target_sample_rate: u32,
    ) -> Self {
        Self {
            provider,
            target_sample_rate: target_sample_rate.max(1),
            needs_reset: true,
            session_key: None,
        }
    }

    /// Assigns a per-session key so the worker isolates VAD state across concurrent sessions.
    pub fn with_session_key(mut self, session_key: impl Into<String>) -> Self {
        self.session_key = Some(session_key.into());
        self
    }

    /// Requests internal VAD state reset on the next evaluated audio frame.
    pub fn reset(&mut self) {
        self.needs_reset = true;
    }

    /// Resamples `pcm` to `target_sample_rate` and evaluates one VAD step.
    pub async fn push_audio(&mut self, pcm: &[u8], sample_rate: u32) -> Vec<TurnDetectionEvent> {
        let resampled = match resample_pcm16le_mono(pcm, sample_rate, self.target_sample_rate) {
            Ok(bytes) => bytes,
            Err(err) => {
                return vec![TurnDetectionEvent::Error {
                    code: err.code(),
                    message: err.to_string(),
                }];
            }
        };

        let reset = self.needs_reset;
        self.needs_reset = false;
        let req = VadStepRequest {
            audio_pcm16le: resampled,
            sample_rate: self.target_sample_rate,
            reset,
            session_key: self.session_key.clone(),
        };
        match self.provider.vad_step(req).await {
            Ok(res) => match res.event {
                VadEvent::SpeechStarted => vec![TurnDetectionEvent::SpeechStarted],
                VadEvent::SpeechStopped => vec![TurnDetectionEvent::SpeechStopped],
                VadEvent::VoiceActive | VadEvent::Silence => Vec::new(),
            },
            Err(err) => vec![TurnDetectionEvent::Error {
                code: err.code,
                message: err.message,
            }],
        }
    }
}

struct ActiveVoiceSession {
    agent_id: Option<String>,
    state: VoiceInputStateKind,
    speech_buffer: Vec<u8>,
    pending_playback_ids: HashSet<String>,
    active_turn_cancel: Option<CancellationToken>,
    vad_needs_reset: bool,
    turn_generation: u64,
}

impl ActiveVoiceSession {
    fn new(agent_id: Option<String>) -> Self {
        Self {
            agent_id,
            state: VoiceInputStateKind::Listening,
            speech_buffer: Vec::new(),
            pending_playback_ids: HashSet::new(),
            active_turn_cancel: None,
            vad_needs_reset: true,
            turn_generation: 0,
        }
    }

    fn cancel_active_turn(&mut self) {
        if let Some(tok) = self.active_turn_cancel.take() {
            tok.cancel();
        }
        self.turn_generation = self.turn_generation.wrapping_add(1);
        self.pending_playback_ids.clear();
    }

    fn has_active_output(&self) -> bool {
        self.active_turn_cancel.is_some()
            || !self.pending_playback_ids.is_empty()
            || matches!(
                self.state,
                VoiceInputStateKind::Thinking | VoiceInputStateKind::Speaking
            )
    }
}

/// Manages active per-connection Realtime Voice sessions cleanly without `Arc` cycles.
#[derive(Default)]
pub struct VoiceSessionManager {
    sessions: Mutex<HashMap<SourceId, ActiveVoiceSession>>,
}

impl VoiceSessionManager {
    /// Creates an empty session manager.
    pub fn new() -> Self {
        Self {
            sessions: Mutex::new(HashMap::new()),
        }
    }

    /// Returns the number of currently active voice sessions (useful for cleanup assertions).
    pub fn active_session_count(&self) -> usize {
        self.sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }

    /// Immediately cancels and removes any voice session owned by `source_id`.
    pub fn detach_source(&self, source_id: SourceId) {
        let removed = self
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&source_id);
        if let Some(mut session) = removed {
            session.cancel_active_turn();
            session.speech_buffer.clear();
        }
    }

    /// Activates or deactivates Realtime Voice mode for `source_id`.
    pub async fn set_voice_mode(
        &self,
        source_id: SourceId,
        req: SetVoiceModeRequest,
        speech: &SpeechService,
        agents: &Arc<AgentManager>,
        lyrel_home: &std::path::Path,
        sender: &OutboundSender,
    ) {
        let req_id = req.request_id.clone();

        if !req.enabled {
            let agent_id = {
                let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
                guard.remove(&source_id).and_then(|mut session| {
                    session.cancel_active_turn();
                    session.speech_buffer.clear();
                    session.agent_id
                })
            };
            emit_voice(
                sender,
                &VoiceSpeechOutbound::SetVoiceModeResponse {
                    payload: SetVoiceModeResponsePayload {
                        enabled: false,
                        request_id: req_id,
                        agent_id: agent_id.clone(),
                        error_code: None,
                        error: None,
                    },
                },
            );
            emit_voice_state(
                sender,
                VoiceInputStateKind::Idle,
                agent_id,
                Some("disabled".to_owned()),
            );
            return;
        }

        // 1. Reject explicitly if daemon configuration keeps voice mode disabled.
        let cfg = speech.config.resolve();
        if !cfg.voice_mode_enabled {
            emit_voice(
                sender,
                &VoiceSpeechOutbound::SetVoiceModeResponse {
                    payload: SetVoiceModeResponsePayload {
                        enabled: false,
                        request_id: req_id,
                        agent_id: req.agent_id,
                        error_code: Some(ERR_VOICE_MODE_DISABLED.to_owned()),
                        error: Some(
                            "Voice mode is disabled in daemon speech configuration".to_owned(),
                        ),
                    },
                },
            );
            return;
        }

        // 2. Reject explicitly if any configured local voice role is missing its model file.
        let mut missing_models: Vec<&'static str> = Vec::new();
        for (kind, model_id) in [
            (cfg.voice_turn_detection, "silero-vad"),
            (cfg.voice_stt, "parakeet-stt"),
            (cfg.voice_tts, "sherpa-tts"),
        ] {
            if kind == SpeechProviderKind::Local
                && !speech.models.is_ready(model_id)
                && !missing_models.contains(&model_id)
            {
                missing_models.push(model_id);
            }
        }
        if !missing_models.is_empty() {
            emit_voice(
                sender,
                &VoiceSpeechOutbound::SetVoiceModeResponse {
                    payload: SetVoiceModeResponsePayload {
                        enabled: false,
                        request_id: req_id,
                        agent_id: req.agent_id,
                        error_code: Some(ERR_MISSING_LOCAL_MODELS.to_owned()),
                        error: Some(format!(
                            "Missing required local speech models: {}",
                            missing_models.join(", ")
                        )),
                    },
                },
            );
            return;
        }

        // 3. Resolve target agent (or create a hidden voice background agent if omitted).
        let agent_id = match req
            .agent_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(id) => Some(id.to_owned()),
            None => match agents
                .create_agent(CreateAgentInput {
                    id: None,
                    provider: "mock".to_owned(),
                    cwd: lyrel_home.to_string_lossy().into_owned(),
                    workspace_id: None,
                    title: Some("Voice Assistant".to_owned()),
                    model: None,
                    mode: None,
                    thinking: None,
                    provider_options: Default::default(),
                    tool_policy: ToolPolicy {
                        preapproved: Vec::new(),
                        unmatched: UnmatchedToolPolicy::Deny,
                        deny_message: Some(
                            "Hidden voice background agent denies unmatched tools by default."
                                .to_owned(),
                        ),
                    },
                    background: true,
                    internal: true,
                    parent_agent_id: None,
                })
                .await
            {
                Ok(agent) => Some(agent.id),
                Err(err) => {
                    let redacted = crate::speech::provider::redact_secret(
                        &err.to_string(),
                        cfg.openai_api_key.as_deref(),
                    );
                    emit_voice(
                        sender,
                        &VoiceSpeechOutbound::SetVoiceModeResponse {
                            payload: SetVoiceModeResponsePayload {
                                enabled: false,
                                request_id: req_id,
                                agent_id: None,
                                error_code: Some(ERR_VOICE_AGENT_CREATE_FAILED.to_owned()),
                                error: Some(format!(
                                    "Failed to create hidden voice background agent: {redacted}"
                                )),
                            },
                        },
                    );
                    return;
                }
            },
        };

        {
            let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(mut prev) = guard.remove(&source_id) {
                prev.cancel_active_turn();
                prev.speech_buffer.clear();
            }
            guard.insert(source_id, ActiveVoiceSession::new(agent_id.clone()));
        }

        emit_voice(
            sender,
            &VoiceSpeechOutbound::SetVoiceModeResponse {
                payload: SetVoiceModeResponsePayload {
                    enabled: true,
                    request_id: req_id,
                    agent_id: agent_id.clone(),
                    error_code: None,
                    error: None,
                },
            },
        );
        emit_voice_state(sender, VoiceInputStateKind::Listening, agent_id, None);
    }

    /// Processes an inbound PCM16LE mono audio chunk, drives VAD, triggers barge-in, and runs turns.
    pub async fn handle_audio_chunk(
        self: &Arc<Self>,
        source_id: SourceId,
        req: VoiceAudioChunkRequest,
        speech: &SpeechService,
        agents: &Arc<AgentManager>,
        sender: &OutboundSender,
    ) -> Result<(), (&'static str, String)> {
        let vad_reset = {
            let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            let Some(session) = guard.get_mut(&source_id) else {
                return Err((
                    ERR_VOICE_SESSION_INACTIVE,
                    "Voice mode is not active for this connection".to_owned(),
                ));
            };
            let reset = session.vad_needs_reset;
            session.vad_needs_reset = false;
            reset
        };

        if req.audio.len() > (MAX_VOICE_CHUNK_RAW_BYTES.saturating_mul(4) / 3).saturating_add(8) {
            return Err((
                ERR_CHUNK_TOO_LARGE,
                "voice_audio_chunk exceeds maximum permitted size".to_owned(),
            ));
        }

        let raw_pcm = STANDARD.decode(req.audio.as_bytes()).map_err(|_| {
            (
                ERR_INVALID_AUDIO_PAYLOAD,
                "voice_audio_chunk audio must be valid base64".to_owned(),
            )
        })?;
        if raw_pcm.len() > MAX_VOICE_CHUNK_RAW_BYTES {
            return Err((
                ERR_CHUNK_TOO_LARGE,
                "voice_audio_chunk exceeds maximum permitted size".to_owned(),
            ));
        }

        let input_rate = parse_pcm_rate_from_format(&req.format).unwrap_or(DEFAULT_SAMPLE_RATE_HZ);
        let pcm_16k = resample_pcm16le_mono(&raw_pcm, input_rate, DEFAULT_SAMPLE_RATE_HZ)
            .map_err(|err| (err.code(), err.to_string()))?;

        // Re-resolve active VAD provider per chunk so hot-switched config takes effect immediately,
        // and isolate worker state per connection via `session_key`.
        let vad_provider = speech.active_turn_detection_provider();
        let mut vad_session =
            TurnDetectionSession::with_sample_rate(vad_provider, DEFAULT_SAMPLE_RATE_HZ)
                .with_session_key(format!("voice-src-{}", source_id.get()));
        vad_session.needs_reset = vad_reset;
        let events = vad_session
            .push_audio(&pcm_16k, DEFAULT_SAMPLE_RATE_HZ)
            .await;

        let mut should_commit = req.is_last;
        let mut trigger_barge_in = false;
        let mut vad_error: Option<(&'static str, String)> = None;

        for evt in events {
            match evt {
                TurnDetectionEvent::SpeechStarted => {
                    trigger_barge_in = true;
                }
                TurnDetectionEvent::SpeechStopped => {
                    should_commit = true;
                }
                TurnDetectionEvent::Error { code, message } => {
                    vad_error = Some((code, message));
                }
            }
        }

        // Apply state updates atomically under the session lock.
        let turn_to_spawn: Option<(u64, CancellationToken, Vec<u8>, Option<String>)> = {
            let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            let Some(session) = guard.get_mut(&source_id) else {
                return Ok(());
            };

            if trigger_barge_in && session.has_active_output() {
                session.cancel_active_turn();
                session.speech_buffer.clear();
                session.state = VoiceInputStateKind::Interrupted;
                emit_voice_state(
                    sender,
                    VoiceInputStateKind::Interrupted,
                    session.agent_id.clone(),
                    Some("barge_in".to_owned()),
                );
            }

            if !pcm_16k.is_empty() {
                if session.speech_buffer.len().saturating_add(pcm_16k.len())
                    > MAX_VOICE_SPEECH_BUFFER_BYTES
                {
                    session.speech_buffer.clear();
                    return Err((
                        ERR_BUFFER_OVERFLOW,
                        "Voice speech buffer exceeded maximum permitted size".to_owned(),
                    ));
                }
                session.speech_buffer.extend_from_slice(&pcm_16k);
            }

            if should_commit && !session.speech_buffer.is_empty() {
                session.cancel_active_turn();
                let audio_pcm = std::mem::take(&mut session.speech_buffer);
                let cancel = CancellationToken::new();
                session.active_turn_cancel = Some(cancel.clone());
                session.state = VoiceInputStateKind::Thinking;
                let generation = session.turn_generation;
                Some((generation, cancel, audio_pcm, session.agent_id.clone()))
            } else {
                None
            }
        };

        if let Some((generation, cancel, audio_pcm, target_agent_id)) = turn_to_spawn {
            let manager = Arc::clone(self);
            let stt_provider = speech.active_voice_stt_provider();
            let tts_provider = speech.active_voice_tts_provider();
            let agents_clone = Arc::clone(agents);
            let sender_clone = sender.clone();
            tokio::spawn(async move {
                manager
                    .run_voice_turn(
                        source_id,
                        generation,
                        cancel,
                        audio_pcm,
                        target_agent_id,
                        stt_provider,
                        tts_provider,
                        agents_clone,
                        sender_clone,
                    )
                    .await;
            });
        } else if let Some((code, message)) = vad_error {
            return Err((code, message));
        }

        Ok(())
    }

    /// Acknowledges completion of one emitted `audio_output` chunk ID.
    pub fn handle_audio_played(
        &self,
        source_id: SourceId,
        req: AudioPlayedRequest,
        sender: &OutboundSender,
    ) {
        let transition_to_listening = {
            let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            let Some(session) = guard.get_mut(&source_id) else {
                return;
            };
            if !session.pending_playback_ids.remove(&req.id) {
                return;
            }
            if session.pending_playback_ids.is_empty()
                && session.state == VoiceInputStateKind::Speaking
            {
                session.active_turn_cancel = None;
                session.state = VoiceInputStateKind::Listening;
                Some(session.agent_id.clone())
            } else {
                None
            }
        };

        if let Some(agent_id) = transition_to_listening {
            emit_voice_state(sender, VoiceInputStateKind::Listening, agent_id, None);
        }
    }

    /// Immediately aborts any active voice turn/TTS output for `source_id`.
    pub fn handle_abort(&self, source_id: SourceId, sender: &OutboundSender) {
        let interrupted_agent = {
            let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            let Some(session) = guard.get_mut(&source_id) else {
                return;
            };
            session.cancel_active_turn();
            session.speech_buffer.clear();
            session.vad_needs_reset = true;
            session.state = VoiceInputStateKind::Interrupted;
            Some(session.agent_id.clone())
        };

        if let Some(agent_id) = interrupted_agent {
            emit_voice_state(
                sender,
                VoiceInputStateKind::Interrupted,
                agent_id,
                Some("abort_request".to_owned()),
            );
        }
    }

    fn is_generation_active(&self, source_id: SourceId, generation: u64) -> bool {
        self.sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&source_id)
            .is_some_and(|s| s.turn_generation == generation)
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_voice_turn(
        self: Arc<Self>,
        source_id: SourceId,
        generation: u64,
        cancel: CancellationToken,
        audio_pcm: Vec<u8>,
        agent_id: Option<String>,
        stt_provider: Arc<dyn crate::speech::provider::SpeechProvider>,
        tts_provider: Arc<dyn crate::speech::provider::SpeechProvider>,
        agents: Arc<AgentManager>,
        sender: OutboundSender,
    ) {
        if cancel.is_cancelled() || !self.is_generation_active(source_id, generation) {
            return;
        }
        emit_voice_state(
            &sender,
            VoiceInputStateKind::Thinking,
            agent_id.clone(),
            None,
        );

        // 1. Transcribe utterance via active STT provider.
        let stt_result = tokio::select! {
            biased;
            () = cancel.cancelled() => return,
            res = stt_provider.transcribe(SttRequest {
                audio_pcm16le: audio_pcm,
                sample_rate: DEFAULT_SAMPLE_RATE_HZ,
                language: None,
                prompt: None,
            }) => res,
        };

        let transcript = match stt_result {
            Ok(res) => res.text,
            Err(err) => {
                self.finish_turn_to_listening(source_id, generation, &sender, Some(err));
                return;
            }
        };

        if cancel.is_cancelled() || !self.is_generation_active(source_id, generation) {
            return;
        }

        emit_voice(
            &sender,
            &VoiceSpeechOutbound::TranscriptionResult {
                payload: TranscriptionResultPayload {
                    text: transcript.clone(),
                    agent_id: agent_id.clone(),
                    is_final: true,
                },
            },
        );

        // 2. Sync user transcript bidirectionally into the target Agent session Timeline.
        let turn_id = format!("vturn_{}", Uuid::new_v4().simple());
        if let Some(ref target_id) = agent_id {
            let provider_name = agents
                .get_agent(target_id)
                .ok()
                .flatten()
                .map(|a| a.provider)
                .unwrap_or_else(|| "voice".to_owned());
            if let Err(err) = agents.append_timeline_item(
                target_id,
                &provider_name,
                json!({
                    "type": "user_message",
                    "text": transcript,
                    "source": "voice",
                }),
                Some(turn_id.clone()),
                true,
                None,
            ) {
                eprintln!(
                    "[voice_session] failed appending user_message timeline item for agent '{target_id}': {err}"
                );
            }
        }

        if cancel.is_cancelled() || !self.is_generation_active(source_id, generation) {
            return;
        }

        // 3. Produce assistant text reply and sync bidirectionally to Timeline.
        let reply_text = format!("Acknowledged: {transcript}");
        if let Some(ref target_id) = agent_id {
            let provider_name = agents
                .get_agent(target_id)
                .ok()
                .flatten()
                .map(|a| a.provider)
                .unwrap_or_else(|| "voice".to_owned());
            if let Err(err) = agents.append_timeline_item(
                target_id,
                &provider_name,
                json!({
                    "type": "assistant_message",
                    "messageId": format!("vmsg_{}", Uuid::new_v4().simple()),
                    "text": reply_text,
                    "source": "voice",
                }),
                Some(turn_id),
                false,
                None,
            ) {
                eprintln!(
                    "[voice_session] failed appending assistant_message timeline item for agent '{target_id}': {err}"
                );
            }
        }

        emit_voice(
            &sender,
            &VoiceSpeechOutbound::AssistantChunk {
                payload: AssistantChunkPayload {
                    text: reply_text.clone(),
                    is_final: true,
                    agent_id: agent_id.clone(),
                },
            },
        );

        // 4. Synthesize TTS via active TTS provider (cancelled immediately on barge-in/abort).
        let tts_result = tokio::select! {
            biased;
            () = cancel.cancelled() => return,
            res = tts_provider.synthesize(TtsRequest {
                text: reply_text,
                voice: None,
                sample_rate: DEFAULT_SAMPLE_RATE_HZ,
            }) => res,
        };

        let tts = match tts_result {
            Ok(res) => res,
            Err(err) => {
                self.finish_turn_to_listening(source_id, generation, &sender, Some(err));
                return;
            }
        };

        if cancel.is_cancelled() || !self.is_generation_active(source_id, generation) {
            return;
        }

        let chunks = chunk_buffer(&tts.audio_pcm16le, TTS_OUTPUT_CHUNK_BYTES);
        if chunks.is_empty() {
            self.finish_turn_to_listening(source_id, generation, &sender, None);
            return;
        }

        let chunk_ids: Vec<String> = (0..chunks.len())
            .map(|_| format!("aud_{}", Uuid::new_v4().simple()))
            .collect();

        // Transition to Speaking and register all pending playback IDs atomically.
        let entered_speaking = {
            let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(session) = guard.get_mut(&source_id)
                && session.turn_generation == generation
                && !cancel.is_cancelled()
            {
                session.state = VoiceInputStateKind::Speaking;
                session
                    .pending_playback_ids
                    .extend(chunk_ids.iter().cloned());
                true
            } else {
                false
            }
        };
        if !entered_speaking {
            return;
        }

        emit_voice_state(
            &sender,
            VoiceInputStateKind::Speaking,
            agent_id.clone(),
            None,
        );

        // Emit audio chunks one by one, checking cancellation before EVERY chunk.
        let last_idx = chunks.len() - 1;
        for (idx, (chunk_bytes, chunk_id)) in chunks.into_iter().zip(chunk_ids).enumerate() {
            if cancel.is_cancelled() || !self.is_generation_active(source_id, generation) {
                return;
            }
            emit_voice(
                &sender,
                &VoiceSpeechOutbound::AudioOutput {
                    payload: AudioOutputPayload {
                        id: chunk_id,
                        audio: STANDARD.encode(&chunk_bytes),
                        format: tts.format.clone(),
                        is_last: idx == last_idx,
                    },
                },
            );
            if idx < last_idx {
                tokio::task::yield_now().await;
            }
        }
    }

    fn finish_turn_to_listening(
        &self,
        source_id: SourceId,
        generation: u64,
        sender: &OutboundSender,
        err: Option<SpeechError>,
    ) {
        let transition = {
            let mut guard = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(session) = guard.get_mut(&source_id)
                && session.turn_generation == generation
            {
                session.active_turn_cancel = None;
                session.pending_playback_ids.clear();
                session.state = VoiceInputStateKind::Listening;
                Some((
                    session.agent_id.clone(),
                    err.map(|e| format!("{}: {}", e.code, e.message)),
                ))
            } else {
                None
            }
        };
        if let Some((agent_id, reason)) = transition {
            emit_voice_state(sender, VoiceInputStateKind::Listening, agent_id, reason);
        }
    }
}

/// Dispatches Realtime Voice inbound messages (`SetVoiceMode`, `VoiceAudioChunk`, `AudioPlayed`,
/// `AbortRequest`) from `ws_transport`. Returns `Err(msg)` for variants handled elsewhere.
pub async fn handle_voice_inbound(
    msg: VoiceSpeechInbound,
    source_id: SourceId,
    request_id: Option<&str>,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) -> Result<(), VoiceSpeechInbound> {
    match msg {
        VoiceSpeechInbound::SetVoiceMode(req) => {
            state
                .speech
                .voice
                .set_voice_mode(
                    source_id,
                    req,
                    &state.speech,
                    &state.agents,
                    &state.lyrel_home,
                    sender,
                )
                .await;
            Ok(())
        }
        VoiceSpeechInbound::VoiceAudioChunk(req) => {
            if let Err((code, message)) = state
                .speech
                .voice
                .handle_audio_chunk(source_id, req, &state.speech, &state.agents, sender)
                .await
            {
                send_voice_rpc_error(
                    sender,
                    request_id.unwrap_or(""),
                    "voice_audio_chunk",
                    code,
                    &message,
                );
            }
            Ok(())
        }
        VoiceSpeechInbound::AudioPlayed(req) => {
            state
                .speech
                .voice
                .handle_audio_played(source_id, req, sender);
            Ok(())
        }
        VoiceSpeechInbound::AbortRequest => {
            state.speech.voice.handle_abort(source_id, sender);
            Ok(())
        }
        other => Err(other),
    }
}

fn emit_voice(sender: &OutboundSender, msg: &VoiceSpeechOutbound) {
    let envelope = json!({
        "type": "session",
        "message": msg,
    });
    let _ = sender.send_json(&envelope);
}

fn emit_voice_state(
    sender: &OutboundSender,
    state: VoiceInputStateKind,
    agent_id: Option<String>,
    reason: Option<String>,
) {
    emit_voice(
        sender,
        &VoiceSpeechOutbound::VoiceInputState {
            payload: VoiceInputStatePayload {
                state,
                agent_id,
                reason,
            },
        },
    );
}

fn send_voice_rpc_error(
    sender: &OutboundSender,
    request_id: &str,
    request_type: &str,
    code: &str,
    message: &str,
) {
    let envelope: Value = json!({
        "type": "session",
        "message": {
            "type": "rpc_error",
            "payload": {
                "requestId": request_id,
                "requestType": request_type,
                "code": code,
                "error": message,
            }
        }
    });
    let _ = sender.send_json(&envelope);
}

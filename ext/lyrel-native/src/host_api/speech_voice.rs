//! HostApi internal delegation methods for the $d domain.

use nsh_core::prelude::*;
use serde_json::{Value, json};
use std::sync::atomic::Ordering;
#[cfg(not(target_arch = "wasm32"))]
use std::time::Duration;

use super::{HostApi, host_id_from};
use crate::audio_engine::PCM_FORMAT_MIME;
use crate::dto::speech_voice::*;
use crate::error::{CODE_INVALID_ARGUMENT, coded_error};
use crate::runtime::engine_dispatch::{
    ENGINE_VOICE_SPEECH_LISTENERS, current_thread_mailbox_id, maybe_prune_thread_mailbox,
};
use crate::runtime::host_registry::core;
use crate::runtime::{send_host_notification, send_host_rpc};
#[cfg(not(target_arch = "wasm32"))]
use crate::transport::native_ws::client_runtime;

impl HostApi {
    /// Returns voice capabilities learned from `server_info.capabilities.voice` on admission.
    pub(super) fn voice_capabilities_impl(&self) -> VoiceCapabilitiesDto {
        core()
            .hosts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&self.host_id)
            .and_then(|e| e.summary.voice_capabilities.clone())
            .unwrap_or_default()
    }

    /// Reads secret-redacted effective speech settings via `get_daemon_config_request`.
    pub(super) async fn get_speech_config_impl(
        this: Instance<Self>,
    ) -> Result<SpeechConfigDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "get_daemon_config_request" }),
            true,
            10_000,
        )
        .await?;
        Ok(parse_speech_config_from_daemon_config(&resp))
    }

    /// Updates speech settings via `set_daemon_config_request` and returns the redacted snapshot.
    ///
    /// Set `clearOpenaiApiKey: true` to transmit explicit JSON `null` clearing `speech.openai.apiKey`.
    pub(super) async fn update_speech_config_impl(
        this: Instance<Self>,
        patch: SpeechConfigPatchInputDto,
    ) -> Result<SpeechConfigDto, String> {
        let host_id = host_id_from(&this)?;
        let msg = build_set_speech_config_request(&patch)?;
        let resp = send_host_rpc(&host_id, msg, false, 15_000).await?;
        Ok(parse_speech_config_from_daemon_config(&resp))
    }

    /// Lists local `sherpa-onnx` speech models (`speech.local_models.list.request`).
    pub(super) async fn list_local_speech_models_impl(
        this: Instance<Self>,
    ) -> Result<LocalSpeechModelsListResultDto, String> {
        let host_id = host_id_from(&this)?;
        let resp = send_host_rpc(
            &host_id,
            json!({ "type": "speech.local_models.list.request" }),
            true,
            10_000,
        )
        .await?;
        parse_local_speech_models_list_response(&resp)
    }

    /// Downloads a local speech model by catalog ID (`speech.local_models.download.request`).
    pub(super) async fn download_local_speech_model_impl(
        this: Instance<Self>,
        model_id: String,
    ) -> Result<LocalSpeechModelActionResultDto, String> {
        let host_id = host_id_from(&this)?;
        let trimmed = model_id.trim();
        if trimmed.is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "modelId must not be empty",
                false,
            ));
        }
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "speech.local_models.download.request",
                "modelId": trimmed,
            }),
            false,
            120_000,
        )
        .await?;
        parse_local_speech_model_action_response(&resp)
    }

    /// Deletes a local speech model by catalog ID (`speech.local_models.delete.request`).
    pub(super) async fn delete_local_speech_model_impl(
        this: Instance<Self>,
        model_id: String,
    ) -> Result<LocalSpeechModelActionResultDto, String> {
        let host_id = host_id_from(&this)?;
        let trimmed = model_id.trim();
        if trimmed.is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "modelId must not be empty",
                false,
            ));
        }
        let resp = send_host_rpc(
            &host_id,
            json!({
                "type": "speech.local_models.delete.request",
                "modelId": trimmed,
            }),
            false,
            30_000,
        )
        .await?;
        parse_local_speech_model_action_response(&resp)
    }

    /// Starts a streaming dictation session (`dictation_stream_start`), opens audio capture
    /// through the OS audio stack (or explicit `useSynthetic: true` synthetic pipeline),
    /// streams 16 kHz PCM16LE mono chunks, and acquires `KeepAwake`.
    pub(super) async fn start_dictation_impl(
        this: Instance<Self>,
        input: DictationStartInputDto,
    ) -> Result<DictationStateDto, String> {
        let host_id = host_id_from(&this)?;
        let dictation_id = input
            .dictation_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| {
                let n = core().next_id.fetch_add(1, Ordering::Relaxed);
                format!("dict_{n}")
            });
        let (state, capture_stop) =
            core()
                .voice
                .start_dictation_capture(&host_id, dictation_id.clone(), &input)?;
        let mut msg = json!({
            "type": "dictation_stream_start",
            "dictationId": dictation_id,
            "format": PCM_FORMAT_MIME,
        });
        if let Some(prompt) = input
            .transcription_prompt
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            msg["transcriptionPrompt"] = Value::String(prompt.to_owned());
        }
        if let Err(err) = send_host_notification(&host_id, msg) {
            core().voice.abort_dictation_start(&host_id, &err);
            return Err(err);
        }

        let pump_host_id = host_id.clone();
        let pump_dict_id = dictation_id.clone();
        #[cfg(not(target_arch = "wasm32"))]
        client_runtime().spawn(async move {
            while !capture_stop.load(Ordering::Relaxed) {
                tokio::time::sleep(Duration::from_millis(80)).await;
                if capture_stop.load(Ordering::Relaxed) {
                    break;
                }
                let Ok(chunks) = core().voice.drain_dictation_capture_chunks(&pump_host_id) else {
                    break;
                };
                for (cid, seq, chunk) in chunks {
                    if cid != pump_dict_id {
                        break;
                    }
                    let msg = json!({
                        "type": "dictation_stream_chunk",
                        "dictationId": cid,
                        "seq": seq,
                        "audio": chunk.pcm16le_base64,
                        "format": chunk.format,
                    });
                    if send_host_notification(&pump_host_id, msg).is_err() {
                        return;
                    }
                }
            }
        });
        #[cfg(target_arch = "wasm32")]
        let _ = (capture_stop, pump_host_id, pump_dict_id);

        Ok(state)
    }

    /// Injects deterministic base64 PCM16LE audio into the active synthetic dictation capture
    /// pipeline, updating the native RMS level meter immediately.
    pub(super) fn push_synthetic_dictation_pcm_base64_impl(
        &self,
        pcm16le_base64: String,
        source_rate_hz: Option<u32>,
    ) -> Result<u32, String> {
        core().voice.push_synthetic_dictation_pcm_base64(
            &self.host_id,
            &pcm16le_base64,
            source_rate_hz,
        )
    }

    /// Generates and injects a deterministic sine wave into the active synthetic dictation
    /// capture pipeline, updating the native RMS level meter immediately.
    pub(super) fn push_synthetic_dictation_sine_impl(
        &self,
        frequency_hz: f64,
        duration_ms: u32,
        amplitude: f64,
        source_rate_hz: Option<u32>,
    ) -> Result<u32, String> {
        core().voice.push_synthetic_dictation_sine(
            &self.host_id,
            frequency_hz,
            duration_ms,
            amplitude,
            source_rate_hz,
        )
    }

    /// Mutes or unmutes application audio output playback on this host (e.g. while dictating).
    pub(super) fn set_audio_output_muted_impl(&self, muted: bool) {
        core().voice.set_output_muted(&self.host_id, muted);
    }

    /// Returns whether application audio output playback is currently muted on this host.
    pub(super) fn audio_output_muted_impl(&self) -> bool {
        core().voice.output_muted(&self.host_id)
    }

    /// Stops capture, flushes any remaining audio chunks, finishes the active dictation stream
    /// (`dictation_stream_finish`), and returns updated state.
    ///
    /// If zero chunks were captured, cancels cleanly and releases `KeepAwake` immediately so the
    /// daemon does not stall waiting for chunk `0`.
    pub(super) async fn finish_dictation_impl(
        this: Instance<Self>,
    ) -> Result<DictationStateDto, String> {
        let host_id = host_id_from(&this)?;
        let tail_chunks = core().voice.stop_dictation_capture_and_drain(&host_id)?;
        for (cid, seq, chunk) in tail_chunks {
            let msg = json!({
                "type": "dictation_stream_chunk",
                "dictationId": cid,
                "seq": seq,
                "audio": chunk.pcm16le_base64,
                "format": chunk.format,
            });
            send_host_notification(&host_id, msg)?;
        }
        let (dictation_id, next_seq) = core().voice.mark_dictation_finishing(&host_id)?;
        if next_seq == 0 {
            let _ = core().voice.cancel_dictation_local(&host_id);
            let _ = send_host_notification(
                &host_id,
                json!({
                    "type": "dictation_stream_cancel",
                    "dictationId": dictation_id,
                }),
            );
            return Ok(core().voice.dictation_state(&host_id));
        }
        let final_seq = next_seq.saturating_sub(1);
        send_host_notification(
            &host_id,
            json!({
                "type": "dictation_stream_finish",
                "dictationId": dictation_id,
                "finalSeq": final_seq,
            }),
        )?;
        Ok(core().voice.dictation_state(&host_id))
    }

    /// Cancels the active dictation stream (`dictation_stream_cancel`), clears buffers, and
    /// releases its `KeepAwake` lease.
    pub(super) async fn cancel_dictation_impl(this: Instance<Self>) -> Result<(), String> {
        let host_id = host_id_from(&this)?;
        if let Some(dictation_id) = core().voice.cancel_dictation_local(&host_id) {
            let _ = send_host_notification(
                &host_id,
                json!({
                    "type": "dictation_stream_cancel",
                    "dictationId": dictation_id,
                }),
            );
        }
        Ok(())
    }

    /// Returns a read-only snapshot of the Rust-owned dictation stream state.
    pub(super) fn dictation_state_impl(&self) -> DictationStateDto {
        core().voice.dictation_state(&self.host_id)
    }

    /// Enables or disables Realtime Voice mode (`set_voice_mode`).
    ///
    /// On `enabled: true` success, acquires a `KeepAwake` lease. On `enabled: false` or error,
    /// clears playback buffers and releases `KeepAwake`.
    pub(super) async fn set_voice_mode_impl(
        this: Instance<Self>,
        enabled: bool,
        agent_id: Option<String>,
        use_synthetic: Option<bool>,
    ) -> Result<VoiceModeResultDto, String> {
        let host_id = host_id_from(&this)?;
        let mut msg = json!({
            "type": "set_voice_mode",
            "enabled": enabled,
        });
        if let Some(aid) = agent_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            msg["agentId"] = Value::String(aid.to_owned());
        }
        match send_host_rpc(&host_id, msg, false, 15_000).await {
            Ok(resp) => {
                let parsed = parse_set_voice_mode_response(&resp)?;
                core()
                    .voice
                    .apply_voice_mode_result(&host_id, &parsed, use_synthetic);
                Ok(parsed)
            }
            Err(err) => {
                if !enabled {
                    core().voice.suspend_local(&host_id, Some("disable_error"));
                } else {
                    let failed = VoiceModeResultDto {
                        enabled: false,
                        request_id: None,
                        agent_id,
                        error_code: None,
                        error: Some(err.clone()),
                    };
                    core()
                        .voice
                        .apply_voice_mode_result(&host_id, &failed, use_synthetic);
                }
                Err(err)
            }
        }
    }

    /// Resamples and transmits a Realtime Voice PCM16LE base64 chunk (`voice_audio_chunk`).
    ///
    /// Silently drops the chunk without sending when muted.
    pub(super) async fn send_voice_pcm_base64_impl(
        this: Instance<Self>,
        pcm16le_base64: String,
        source_rate_hz: Option<u32>,
        is_last: Option<bool>,
    ) -> Result<(), String> {
        let host_id = host_id_from(&this)?;
        let Some(chunk) =
            core()
                .voice
                .prepare_voice_chunk(&host_id, &pcm16le_base64, source_rate_hz)?
        else {
            return Ok(());
        };
        let msg = json!({
            "type": "voice_audio_chunk",
            "audio": chunk.pcm16le_base64,
            "format": chunk.format,
            "isLast": is_last.unwrap_or(false),
        });
        send_host_notification(&host_id, msg)
    }

    /// Mutes or unmutes outbound microphone capture for the active Realtime Voice session.
    pub(super) fn set_voice_muted_impl(&self, muted: bool) {
        core().voice.set_voice_muted(&self.host_id, muted);
    }

    /// Aborts the current Realtime Voice assistant turn (`abort_request`) and IMMEDIATELY
    /// flushes the local TTS playback queue.
    pub(super) async fn abort_voice_turn_impl(this: Instance<Self>) -> Result<(), String> {
        let host_id = host_id_from(&this)?;
        core()
            .voice
            .flush_voice_playback(&host_id, Some("interrupted"));
        send_host_notification(&host_id, json!({ "type": "abort_request" }))
    }

    /// Acknowledges playback completion of an `audio_output` item (`audio_played`).
    pub(super) async fn ack_audio_played_impl(
        this: Instance<Self>,
        id: String,
    ) -> Result<(), String> {
        let host_id = host_id_from(&this)?;
        let trimmed = id.trim();
        if trimmed.is_empty() {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "audio_played id must not be empty",
                false,
            ));
        }
        core().voice.ack_audio_played_local(&host_id, trimmed);
        send_host_notification(&host_id, json!({ "type": "audio_played", "id": trimmed }))
    }

    /// Suspends active Realtime Voice and Dictation (e.g. background, lock screen, panel close):
    /// flushes local playback queue, stops level metering, releases `KeepAwake`, and notifies the
    /// daemon when still connected.
    pub(super) async fn suspend_voice_session_impl(
        this: Instance<Self>,
        reason: Option<String>,
    ) -> Result<(), String> {
        let host_id = host_id_from(&this)?;
        let (was_voice_active, active_dictation_id) =
            core().voice.suspend_local(&host_id, reason.as_deref());
        if let Some(dictation_id) = active_dictation_id {
            let _ = send_host_notification(
                &host_id,
                json!({
                    "type": "dictation_stream_cancel",
                    "dictationId": dictation_id,
                }),
            );
        }
        if was_voice_active {
            let _ = send_host_notification(
                &host_id,
                json!({
                    "type": "set_voice_mode",
                    "enabled": false,
                }),
            );
        }
        Ok(())
    }

    /// Returns a read-only snapshot of the Rust-owned Realtime Voice session state.
    pub(super) fn voice_session_state_impl(&self) -> VoiceSessionStateDto {
        core().voice.voice_session_state(&self.host_id)
    }

    /// Runs the native RMS level meter pump, pushing normalized levels (`0.0..=1.0`) directly
    /// into an NSH `AnimatedValue` without per-frame TSX `signal.set()` calls.
    pub(super) async fn run_voice_level_meter_impl(this: Instance<Self>, target: AnimatedRef) {
        let Ok(host_id) = host_id_from(&this) else {
            return;
        };
        let (meter, stop) = core().voice.bind_level_meter(&host_id);
        let mut last = -1.0_f32;
        while !stop.load(Ordering::Relaxed) {
            let rms = meter.rms();
            if (rms - last).abs() > 0.002 {
                target.set(rms);
                last = rms;
            }
            timer(std::time::Duration::from_millis(16)).await;
        }
        target.set(0.0);
        target.stop();
    }

    /// Detaches any bound native `AnimatedValue` voice level meter loop for this host.
    pub(super) fn unbind_voice_level_meter_impl(&self) {
        core().voice.unbind_level_meter(&self.host_id);
    }

    /// Subscribes to structured `VoiceSpeech` inbound events (`dictation_stream_*`,
    /// `voice_input_state`, `transcription_result`, `assistant_chunk`, `audio_output`).
    pub(super) fn on_voice_speech_event_impl(
        &self,
        listener: Callback<VoiceSpeechEventDto>,
    ) -> Result<Stop, String> {
        let _ = current_thread_mailbox_id();
        let id = core().next_id.fetch_add(1, Ordering::Relaxed);
        let host_id = self.host_id.clone();
        ENGINE_VOICE_SPEECH_LISTENERS.with(|map| {
            map.borrow_mut().insert(id, (host_id, listener));
        });
        Ok(Stop::new(move || {
            ENGINE_VOICE_SPEECH_LISTENERS.with(|map| {
                map.borrow_mut().remove(&id);
            });
            maybe_prune_thread_mailbox();
        }))
    }
}

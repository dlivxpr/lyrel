//! Single-writer Rust ownership bridge for Dictation streaming, Realtime Voice sessions,
//! local TTS playback buffering, barge-in flush, native level metering, and `KeepAwake` leases.
//!
//! Architecture invariants:
//! - Rust owns every mutable piece of audio/voice/dictation state per `host_id`.
//! - Inbound `voice_input_state` with `state == "interrupted"` IMMEDIATELY flushes the local
//!   TTS playback queue and pending IDs BEFORE emitting the event to TSX.
//! - Disconnect, background/lock/panel-close suspension, stream completion, cancellation, or
//!   failure automatically releases associated `KeepAwake` leases and clears playback buffers.
//! - High-frequency RMS levels flow exclusively through lock-free [`AudioLevelMeter`] into
//!   NSH `AnimatedRef` — never per-frame TSX `signal.set()`.
//! - Never logs API keys or raw PCM audio frames.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::Value;

use crate::audio_engine::{
    AudioCaptureSession, AudioLevelMeter, AudioProcessor, CODE_INVALID_AUDIO_FORMAT,
    PCM_FORMAT_MIME, SAMPLE_RATE_HZ, SoftwareDspProcessor, audio_error, i16_slice_to_pcm16le_bytes,
    pcm16le_bytes_to_i16, resample_mono_pcm16le,
};
use crate::dto::speech_voice::{
    DictationStartInputDto, DictationStateDto, VoiceModeResultDto, VoiceSessionStateDto,
};
use crate::keep_awake::KeepAwakeController;

/// Maximum queued local TTS playback samples retained per host (~60 s at 16 kHz mono).
const MAX_PLAYBACK_SAMPLES: usize = (SAMPLE_RATE_HZ as usize) * 60;

/// Maximum tracked pending `audio_output` playback IDs per host.
const MAX_PENDING_PLAYBACK_IDS: usize = 256;

/// Output of normalizing and DSP-processing a base64 PCM16LE capture chunk.
#[derive(Debug, Clone, PartialEq)]
pub struct NormalizedCaptureChunk {
    /// Base64-encoded 16 kHz PCM16LE mono audio bytes ready for the daemon wire.
    pub pcm16le_base64: String,
    /// Number of raw PCM16LE bytes after resampling to 16 kHz mono.
    pub byte_len: u32,
    /// Canonical wire format MIME descriptor.
    pub format: &'static str,
    /// Normalized RMS energy (`0.0..=1.0`) measured on the chunk.
    pub level_rms: f64,
}

#[derive(Default)]
struct DictationHostState {
    active: bool,
    dictation_id: Option<String>,
    state: String,
    next_seq: u64,
    ack_seq: i64,
    finish_timeout_ms: Option<u64>,
    partial_text: Option<String>,
    final_text: Option<String>,
    last_error: Option<String>,
    use_synthetic: bool,
    source_rate_hz: u32,
    keep_awake_token: Option<u64>,
}

impl DictationHostState {
    fn new() -> Self {
        Self {
            active: false,
            dictation_id: None,
            state: "idle".to_owned(),
            next_seq: 0,
            ack_seq: -1,
            finish_timeout_ms: None,
            partial_text: None,
            final_text: None,
            last_error: None,
            use_synthetic: false,
            source_rate_hz: SAMPLE_RATE_HZ,
            keep_awake_token: None,
        }
    }

    fn to_dto(&self) -> DictationStateDto {
        DictationStateDto {
            active: self.active,
            dictation_id: self.dictation_id.clone(),
            state: self.state.clone(),
            next_seq: self.next_seq,
            ack_seq: self.ack_seq,
            finish_timeout_ms: self.finish_timeout_ms,
            partial_text: self.partial_text.clone(),
            final_text: self.final_text.clone(),
            last_error: self.last_error.clone(),
            keep_awake_active: self.keep_awake_token.is_some(),
        }
    }
}

struct VoiceSessionHostState {
    active: bool,
    state: String,
    agent_id: Option<String>,
    muted: bool,
    use_synthetic: bool,
    playback_queue: VecDeque<i16>,
    pending_playback_ids: VecDeque<String>,
    keep_awake_token: Option<u64>,
    last_transcript: Option<String>,
    last_assistant_text: Option<String>,
    last_error: Option<String>,
}

impl VoiceSessionHostState {
    fn new() -> Self {
        Self {
            active: false,
            state: "idle".to_owned(),
            agent_id: None,
            muted: false,
            use_synthetic: false,
            playback_queue: VecDeque::new(),
            pending_playback_ids: VecDeque::new(),
            keep_awake_token: None,
            last_transcript: None,
            last_assistant_text: None,
            last_error: None,
        }
    }

    fn to_dto(&self, level_rms: f64) -> VoiceSessionStateDto {
        VoiceSessionStateDto {
            active: self.active,
            state: self.state.clone(),
            agent_id: self.agent_id.clone(),
            muted: self.muted,
            use_synthetic: self.use_synthetic,
            queued_playback_bytes: (self.playback_queue.len() * 2) as u32,
            pending_playback_ids: self.pending_playback_ids.iter().cloned().collect(),
            keep_awake_active: self.keep_awake_token.is_some(),
            level_rms,
            last_transcript: self.last_transcript.clone(),
            last_assistant_text: self.last_assistant_text.clone(),
            last_error: self.last_error.clone(),
        }
    }
}

/// Maximum PCM16LE samples emitted per capture pump chunk (`100 ms` at `16 kHz`).
const CAPTURE_PUMP_CHUNK_SAMPLES: usize = (SAMPLE_RATE_HZ as usize) / 10;

struct HostVoiceEntry {
    dictation: DictationHostState,
    voice: VoiceSessionHostState,
    dsp: SoftwareDspProcessor,
    meter: AudioLevelMeter,
    meter_stop: Option<Arc<AtomicBool>>,
    capture_engine: Option<AudioCaptureSession>,
    capture_stop: Option<Arc<AtomicBool>>,
    output_muted: bool,
}

impl HostVoiceEntry {
    fn new() -> Self {
        Self {
            dictation: DictationHostState::new(),
            voice: VoiceSessionHostState::new(),
            dsp: SoftwareDspProcessor::default(),
            meter: AudioLevelMeter::new(),
            meter_stop: None,
            capture_engine: None,
            capture_stop: None,
            output_muted: false,
        }
    }

    fn flush_playback(&mut self) {
        self.voice.playback_queue.clear();
        self.voice.pending_playback_ids.clear();
        self.dsp.feed_render_reference(&[]);
    }

    fn stop_meter_loop(&mut self) {
        if let Some(flag) = self.meter_stop.take() {
            flag.store(true, Ordering::SeqCst);
        }
        self.meter.reset();
    }

    fn stop_capture_engine(&mut self) {
        if let Some(flag) = self.capture_stop.take() {
            flag.store(true, Ordering::SeqCst);
        }
        if let Some(mut engine) = self.capture_engine.take() {
            engine.close();
        }
    }
}

fn push_bounded(queue: &mut VecDeque<i16>, samples: &[i16], max_len: usize) {
    let overflow = queue
        .len()
        .saturating_add(samples.len())
        .saturating_sub(max_len);
    if overflow > 0 {
        let drain = overflow.min(queue.len());
        queue.drain(..drain);
    }
    let start = samples.len().saturating_sub(max_len);
    queue.extend(samples[start..].iter().copied());
}

fn parse_rate_from_mime(mime: &str) -> u32 {
    for part in mime.split(';').skip(1) {
        if let Some((k, v)) = part.split_once('=')
            && k.trim().eq_ignore_ascii_case("rate")
            && let Ok(rate) = v.trim().parse::<u32>()
            && rate > 0
        {
            return rate;
        }
    }
    SAMPLE_RATE_HZ
}

/// Process-wide single-writer voice/dictation bridge keyed by `host_id`.
///
/// Supports either a borrowed global [`KeepAwakeController`] (production) or an owned
/// injectable controller (isolated unit/integration tests).
enum KeepAwakeRef {
    Shared(&'static KeepAwakeController),
    Owned(Arc<KeepAwakeController>),
}

impl KeepAwakeRef {
    fn get(&self) -> &KeepAwakeController {
        match self {
            Self::Shared(c) => c,
            Self::Owned(c) => c.as_ref(),
        }
    }
}

/// Single-writer coordinator holding per-host dictation, realtime voice, DSP, playback queue,
/// level meter, and `KeepAwake` lease tokens.
pub struct VoiceBridge {
    keep_awake: KeepAwakeRef,
    hosts: Mutex<HashMap<String, HostVoiceEntry>>,
}

impl VoiceBridge {
    /// Creates a bridge wired to the shared global [`KeepAwakeController`].
    pub fn with_shared_keep_awake(controller: &'static KeepAwakeController) -> Self {
        Self {
            keep_awake: KeepAwakeRef::Shared(controller),
            hosts: Mutex::new(HashMap::new()),
        }
    }

    /// Creates a bridge wired to an isolated injectable [`KeepAwakeController`].
    pub fn with_controller(controller: Arc<KeepAwakeController>) -> Self {
        Self {
            keep_awake: KeepAwakeRef::Owned(controller),
            hosts: Mutex::new(HashMap::new()),
        }
    }

    fn release_token(&self, slot: &mut Option<u64>) {
        if let Some(token) = slot.take() {
            let _ = self.keep_awake.get().release(token);
        }
    }

    fn acquire_token(&self, slot: &mut Option<u64>, reason: &str) {
        if slot.is_none() {
            *slot = Some(self.keep_awake.get().acquire(Some(reason)));
        }
    }

    /// Returns the lock-free [`AudioLevelMeter`] and a fresh stop flag for `run_voice_level_meter`.
    ///
    /// Replaces any previously running meter loop for `host_id`.
    pub fn bind_level_meter(&self, host_id: &str) -> (AudioLevelMeter, Arc<AtomicBool>) {
        let mut guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard
            .entry(host_id.to_owned())
            .or_insert_with(HostVoiceEntry::new);
        if let Some(prev) = entry.meter_stop.take() {
            prev.store(true, Ordering::SeqCst);
        }
        let stop = Arc::new(AtomicBool::new(false));
        entry.meter_stop = Some(stop.clone());
        (entry.meter.clone(), stop)
    }

    /// Detaches any active native level meter pump for `host_id`.
    pub fn unbind_level_meter(&self, host_id: &str) {
        let mut guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.get_mut(host_id) {
            entry.stop_meter_loop();
        }
    }

    // -------------------------------------------------------------------------
    // Dictation lifecycle
    // -------------------------------------------------------------------------

    /// Prepares a new dictation stream and acquires a `KeepAwake` lease.
    pub fn begin_dictation(
        &self,
        host_id: &str,
        dictation_id: String,
        input: &DictationStartInputDto,
    ) -> DictationStateDto {
        let mut guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard
            .entry(host_id.to_owned())
            .or_insert_with(HostVoiceEntry::new);
        entry.stop_capture_engine();
        entry.dictation.active = true;
        entry.dictation.dictation_id = Some(dictation_id);
        entry.dictation.state = "recording".to_owned();
        entry.dictation.next_seq = 0;
        entry.dictation.ack_seq = -1;
        entry.dictation.finish_timeout_ms = None;
        entry.dictation.partial_text = None;
        entry.dictation.final_text = None;
        entry.dictation.last_error = None;
        entry.dictation.use_synthetic = input.use_synthetic.unwrap_or(false);
        entry.dictation.source_rate_hz = input
            .source_rate_hz
            .filter(|r| *r > 0)
            .unwrap_or(SAMPLE_RATE_HZ);
        self.acquire_token(&mut entry.dictation.keep_awake_token, "dictation");
        entry.dictation.to_dto()
    }

    /// Starts audio capture via [`AudioEngine`] (real OS audio stack by default, or explicit
    /// `use_synthetic: true` for deterministic testing), opens dictation state, and returns a
    /// capture-pump stop flag alongside the initial [`DictationStateDto`].
    ///
    /// Never bypasses OS microphone permission checks: when `use_synthetic` is `false` or
    /// omitted, OS/cpal failures (including `permission_denied` / `ERR_ACCESS_DENIED`) fail
    /// immediately without falling back to synthetic capture.
    pub fn start_dictation_capture(
        &self,
        host_id: &str,
        dictation_id: String,
        input: &DictationStartInputDto,
    ) -> Result<(DictationStateDto, Arc<AtomicBool>), String> {
        let meter = {
            let mut guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
            let entry = guard
                .entry(host_id.to_owned())
                .or_insert_with(HostVoiceEntry::new);
            entry.stop_capture_engine();
            entry.meter.reset();
            entry.meter.clone()
        };

        let mut engine = if input.use_synthetic.unwrap_or(false) {
            AudioCaptureSession::create_synthetic_with_meter(
                input.source_rate_hz,
                meter,
                input.simulate_permission_denied.unwrap_or(false),
            )
        } else {
            AudioCaptureSession::new_with_meter(meter)
        };

        if let Err(err) = engine.start_capture(input.device_id.clone()) {
            engine.close();
            let mut guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = guard.get_mut(host_id) {
                entry.dictation.active = false;
                entry.dictation.state = "error".to_owned();
                entry.dictation.last_error = Some(err.clone());
                self.release_token(&mut entry.dictation.keep_awake_token);
                entry.meter.reset();
            }
            return Err(err);
        }

        let stop = Arc::new(AtomicBool::new(false));
        let mut guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard
            .entry(host_id.to_owned())
            .or_insert_with(HostVoiceEntry::new);
        entry.stop_capture_engine();
        entry.capture_engine = Some(engine);
        entry.capture_stop = Some(stop.clone());
        entry.dictation.active = true;
        entry.dictation.dictation_id = Some(dictation_id);
        entry.dictation.state = "recording".to_owned();
        entry.dictation.next_seq = 0;
        entry.dictation.ack_seq = -1;
        entry.dictation.finish_timeout_ms = None;
        entry.dictation.partial_text = None;
        entry.dictation.final_text = None;
        entry.dictation.last_error = None;
        entry.dictation.use_synthetic = input.use_synthetic.unwrap_or(false);
        entry.dictation.source_rate_hz = input
            .source_rate_hz
            .filter(|r| *r > 0)
            .unwrap_or(SAMPLE_RATE_HZ);
        self.acquire_token(&mut entry.dictation.keep_awake_token, "dictation");
        Ok((entry.dictation.to_dto(), stop))
    }

    /// Drains currently buffered 16 kHz PCM16LE samples from the active capture [`AudioEngine`]
    /// and reserves the next monotonic `seq` chunk for transmission.
    pub fn drain_dictation_capture_chunks(
        &self,
        host_id: &str,
    ) -> Result<Vec<(String, u64, NormalizedCaptureChunk)>, String> {
        let mut guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = guard.get_mut(host_id) else {
            return Ok(Vec::new());
        };
        if !entry.dictation.active || entry.dictation.state != "recording" {
            return Ok(Vec::new());
        }
        let Some(dictation_id) = entry.dictation.dictation_id.clone() else {
            return Ok(Vec::new());
        };
        let Some(engine) = entry.capture_engine.as_mut() else {
            return Ok(Vec::new());
        };
        let samples = engine.drain_captured_samples_i16()?;
        if samples.is_empty() {
            return Ok(Vec::new());
        }
        let level_rms = f64::from(entry.meter.rms());
        let mut out = Vec::new();
        for slice in samples.chunks(CAPTURE_PUMP_CHUNK_SAMPLES) {
            let encoded_bytes = i16_slice_to_pcm16le_bytes(slice);
            let seq = entry.dictation.next_seq;
            entry.dictation.next_seq = entry.dictation.next_seq.saturating_add(1);
            out.push((
                dictation_id.clone(),
                seq,
                NormalizedCaptureChunk {
                    pcm16le_base64: STANDARD.encode(&encoded_bytes),
                    byte_len: encoded_bytes.len() as u32,
                    format: PCM_FORMAT_MIME,
                    level_rms,
                },
            ));
        }
        Ok(out)
    }

    /// Stops the active dictation capture stream, drains any remaining tail PCM samples into
    /// chunks, and disposes the capture [`AudioEngine`].
    pub fn stop_dictation_capture_and_drain(
        &self,
        host_id: &str,
    ) -> Result<Vec<(String, u64, NormalizedCaptureChunk)>, String> {
        let mut guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = guard.get_mut(host_id) else {
            return Ok(Vec::new());
        };
        if let Some(flag) = entry.capture_stop.take() {
            flag.store(true, Ordering::SeqCst);
        }
        let mut out = Vec::new();
        if let Some(mut engine) = entry.capture_engine.take() {
            engine.stop_capture();
            let samples = engine.drain_captured_samples_i16().unwrap_or_default();
            engine.close();
            if entry.dictation.active
                && let Some(dictation_id) = entry.dictation.dictation_id.clone()
                && !samples.is_empty()
            {
                let level_rms = f64::from(entry.meter.rms());
                for slice in samples.chunks(CAPTURE_PUMP_CHUNK_SAMPLES) {
                    let encoded_bytes = i16_slice_to_pcm16le_bytes(slice);
                    let seq = entry.dictation.next_seq;
                    entry.dictation.next_seq = entry.dictation.next_seq.saturating_add(1);
                    out.push((
                        dictation_id.clone(),
                        seq,
                        NormalizedCaptureChunk {
                            pcm16le_base64: STANDARD.encode(&encoded_bytes),
                            byte_len: encoded_bytes.len() as u32,
                            format: PCM_FORMAT_MIME,
                            level_rms,
                        },
                    ));
                }
            }
        }
        Ok(out)
    }

    /// Injects deterministic base64 PCM16LE audio into the active synthetic dictation capture
    /// pipeline, updating the native RMS level meter immediately.
    pub fn push_synthetic_dictation_pcm_base64(
        &self,
        host_id: &str,
        pcm16le_base64: &str,
        source_rate_hz: Option<u32>,
    ) -> Result<u32, String> {
        let mut guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard.get_mut(host_id).ok_or_else(|| {
            audio_error(
                CODE_INVALID_AUDIO_FORMAT,
                "no active dictation stream for host",
                false,
            )
        })?;
        if !entry.dictation.active || !entry.dictation.use_synthetic {
            return Err(audio_error(
                CODE_INVALID_AUDIO_FORMAT,
                "synthetic dictation capture is not active for host",
                false,
            ));
        }
        let engine = entry.capture_engine.as_mut().ok_or_else(|| {
            audio_error(
                CODE_INVALID_AUDIO_FORMAT,
                "no capture engine bound to synthetic dictation stream",
                false,
            )
        })?;
        engine.push_synthetic_capture(pcm16le_base64.to_owned(), source_rate_hz)
    }

    /// Generates and injects a deterministic sine wave into the active synthetic dictation
    /// capture pipeline, updating the native RMS level meter immediately.
    pub fn push_synthetic_dictation_sine(
        &self,
        host_id: &str,
        frequency_hz: f64,
        duration_ms: u32,
        amplitude: f64,
        source_rate_hz: Option<u32>,
    ) -> Result<u32, String> {
        let mut guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard.get_mut(host_id).ok_or_else(|| {
            audio_error(
                CODE_INVALID_AUDIO_FORMAT,
                "no active dictation stream for host",
                false,
            )
        })?;
        if !entry.dictation.active || !entry.dictation.use_synthetic {
            return Err(audio_error(
                CODE_INVALID_AUDIO_FORMAT,
                "synthetic dictation capture is not active for host",
                false,
            ));
        }
        let engine = entry.capture_engine.as_mut().ok_or_else(|| {
            audio_error(
                CODE_INVALID_AUDIO_FORMAT,
                "no capture engine bound to synthetic dictation stream",
                false,
            )
        })?;
        engine.push_synthetic_sine(frequency_hz, duration_ms, amplitude, source_rate_hz)
    }

    /// Sets or clears application audio output muting for `host_id` (e.g. while dictating).
    pub fn set_output_muted(&self, host_id: &str, muted: bool) {
        let mut guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard
            .entry(host_id.to_owned())
            .or_insert_with(HostVoiceEntry::new);
        entry.output_muted = muted;
        if muted {
            entry.flush_playback();
        }
    }

    /// Returns whether application audio output is currently muted for `host_id`.
    pub fn output_muted(&self, host_id: &str) -> bool {
        let guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        guard.get(host_id).is_some_and(|e| e.output_muted)
    }

    /// Rolls back a failed `dictation_stream_start` send and releases its `KeepAwake` lease.
    pub fn abort_dictation_start(&self, host_id: &str, err: &str) {
        let mut guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.get_mut(host_id) {
            entry.stop_capture_engine();
            entry.dictation.active = false;
            entry.dictation.state = "error".to_owned();
            entry.dictation.last_error = Some(err.to_owned());
            self.release_token(&mut entry.dictation.keep_awake_token);
            entry.meter.reset();
        }
    }

    /// Normalizes a dictation PCM16LE base64 chunk to 16 kHz mono, updates the level meter,
    /// and reserves the next monotonic `seq`.
    pub fn prepare_dictation_chunk(
        &self,
        host_id: &str,
        pcm16le_base64: &str,
        source_rate_hz: Option<u32>,
    ) -> Result<(String, u64, NormalizedCaptureChunk), String> {
        let raw_bytes = STANDARD.decode(pcm16le_base64.trim()).map_err(|e| {
            audio_error(
                CODE_INVALID_AUDIO_FORMAT,
                format!("invalid base64 dictation payload: {e}"),
                false,
            )
        })?;
        let samples = pcm16le_bytes_to_i16(&raw_bytes)?;

        let mut guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard.get_mut(host_id).ok_or_else(|| {
            audio_error(
                CODE_INVALID_AUDIO_FORMAT,
                "no active dictation stream for host",
                false,
            )
        })?;
        if !entry.dictation.active || entry.dictation.state != "recording" {
            return Err(audio_error(
                CODE_INVALID_AUDIO_FORMAT,
                "dictation stream is not currently recording",
                false,
            ));
        }
        let dictation_id = entry.dictation.dictation_id.clone().ok_or_else(|| {
            audio_error(
                CODE_INVALID_AUDIO_FORMAT,
                "dictation stream missing dictationId",
                false,
            )
        })?;
        let from_rate = source_rate_hz
            .filter(|r| *r > 0)
            .unwrap_or(entry.dictation.source_rate_hz);
        let mut resampled = resample_mono_pcm16le(&samples, from_rate, SAMPLE_RATE_HZ)?;
        entry.dsp.process_capture(&mut resampled);
        entry.meter.update_from_pcm16(&resampled);
        let level_rms = f64::from(entry.meter.rms());
        let encoded_bytes = i16_slice_to_pcm16le_bytes(&resampled);
        let seq = entry.dictation.next_seq;
        entry.dictation.next_seq = entry.dictation.next_seq.saturating_add(1);
        Ok((
            dictation_id,
            seq,
            NormalizedCaptureChunk {
                pcm16le_base64: STANDARD.encode(&encoded_bytes),
                byte_len: encoded_bytes.len() as u32,
                format: PCM_FORMAT_MIME,
                level_rms,
            },
        ))
    }

    /// Returns `(dictation_id, next_seq)` for finishing the active dictation stream.
    ///
    /// Transitions active dictation to `"finalizing"` (when `next_seq > 0`).
    pub fn mark_dictation_finishing(&self, host_id: &str) -> Result<(String, u64), String> {
        let mut guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard.get_mut(host_id).ok_or_else(|| {
            audio_error(
                CODE_INVALID_AUDIO_FORMAT,
                "no active dictation stream for host",
                false,
            )
        })?;
        if !entry.dictation.active {
            return Err(audio_error(
                CODE_INVALID_AUDIO_FORMAT,
                "no active dictation stream to finish",
                false,
            ));
        }
        let dictation_id = entry.dictation.dictation_id.clone().ok_or_else(|| {
            audio_error(
                CODE_INVALID_AUDIO_FORMAT,
                "dictation stream missing dictationId",
                false,
            )
        })?;
        let next_seq = entry.dictation.next_seq;
        if next_seq > 0 {
            entry.dictation.state = "finalizing".to_owned();
        }
        Ok((dictation_id, next_seq))
    }

    /// Clears local dictation state and releases its `KeepAwake` lease. Returns the cancelled
    /// `dictation_id` if a stream was active.
    pub fn cancel_dictation_local(&self, host_id: &str) -> Option<String> {
        let mut guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard.get_mut(host_id)?;
        entry.stop_capture_engine();
        let active_id = if entry.dictation.active {
            entry.dictation.dictation_id.clone()
        } else {
            None
        };
        entry.dictation.active = false;
        entry.dictation.state = "cancelled".to_owned();
        entry.dictation.partial_text = None;
        entry.dictation.next_seq = 0;
        entry.dictation.ack_seq = -1;
        entry.dictation.finish_timeout_ms = None;
        self.release_token(&mut entry.dictation.keep_awake_token);
        if !entry.voice.active {
            entry.meter.reset();
        }
        active_id
    }

    /// Returns a read-only snapshot of dictation state for `host_id`.
    pub fn dictation_state(&self, host_id: &str) -> DictationStateDto {
        let guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .get(host_id)
            .map(|e| e.dictation.to_dto())
            .unwrap_or_else(|| DictationHostState::new().to_dto())
    }

    // -------------------------------------------------------------------------
    // Realtime Voice lifecycle
    // -------------------------------------------------------------------------

    /// Applies the outcome of `set_voice_mode` (`enabled == true` acquires `KeepAwake`;
    /// disabled or error immediately releases mic state, playback queue, and `KeepAwake`).
    pub fn apply_voice_mode_result(
        &self,
        host_id: &str,
        result: &VoiceModeResultDto,
        use_synthetic: Option<bool>,
    ) {
        let mut guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard
            .entry(host_id.to_owned())
            .or_insert_with(HostVoiceEntry::new);
        if result.enabled && result.error_code.is_none() && result.error.is_none() {
            entry.voice.active = true;
            entry.voice.state = "listening".to_owned();
            entry.voice.agent_id = result.agent_id.clone();
            if let Some(synth) = use_synthetic {
                entry.voice.use_synthetic = synth;
            }
            entry.voice.last_error = None;
            self.acquire_token(&mut entry.voice.keep_awake_token, "realtime-voice");
        } else {
            entry.voice.active = false;
            entry.voice.state = "idle".to_owned();
            entry.voice.muted = false;
            if let Some(code) = &result.error_code {
                let msg = result.error.as_deref().unwrap_or(code.as_str());
                entry.voice.last_error = Some(format!("{code}: {msg}"));
            } else if let Some(msg) = &result.error {
                entry.voice.last_error = Some(msg.clone());
            } else {
                entry.voice.last_error = None;
            }
            entry.flush_playback();
            self.release_token(&mut entry.voice.keep_awake_token);
            if !entry.dictation.active {
                entry.meter.reset();
            }
        }
    }

    /// Updates local microphone mute state without dropping the active voice session.
    pub fn set_voice_muted(&self, host_id: &str, muted: bool) {
        let mut guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard
            .entry(host_id.to_owned())
            .or_insert_with(HostVoiceEntry::new);
        entry.voice.muted = muted;
        if muted && !entry.dictation.active {
            entry.meter.reset();
        }
    }

    /// Prepares a voice PCM16LE base64 chunk for upload.
    ///
    /// Returns `Ok(None)` when the voice session is muted (silently drops capture without sending).
    pub fn prepare_voice_chunk(
        &self,
        host_id: &str,
        pcm16le_base64: &str,
        source_rate_hz: Option<u32>,
    ) -> Result<Option<NormalizedCaptureChunk>, String> {
        let raw_bytes = STANDARD.decode(pcm16le_base64.trim()).map_err(|e| {
            audio_error(
                CODE_INVALID_AUDIO_FORMAT,
                format!("invalid base64 voice payload: {e}"),
                false,
            )
        })?;
        let samples = pcm16le_bytes_to_i16(&raw_bytes)?;

        let mut guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard
            .entry(host_id.to_owned())
            .or_insert_with(HostVoiceEntry::new);
        if entry.voice.muted {
            return Ok(None);
        }
        let from_rate = source_rate_hz.filter(|r| *r > 0).unwrap_or(SAMPLE_RATE_HZ);
        let mut resampled = resample_mono_pcm16le(&samples, from_rate, SAMPLE_RATE_HZ)?;
        entry.dsp.process_capture(&mut resampled);
        entry.meter.update_from_pcm16(&resampled);
        let level_rms = f64::from(entry.meter.rms());
        let encoded_bytes = i16_slice_to_pcm16le_bytes(&resampled);
        Ok(Some(NormalizedCaptureChunk {
            pcm16le_base64: STANDARD.encode(&encoded_bytes),
            byte_len: encoded_bytes.len() as u32,
            format: PCM_FORMAT_MIME,
            level_rms,
        }))
    }

    /// Immediately flushes the local TTS playback queue and pending IDs (barge-in / abort).
    pub fn flush_voice_playback(&self, host_id: &str, new_state: Option<&str>) {
        let mut guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.get_mut(host_id) {
            entry.flush_playback();
            if let Some(st) = new_state {
                entry.voice.state = st.to_owned();
            }
        }
    }

    /// Removes an acknowledged playback item ID from the pending queue.
    pub fn ack_audio_played_local(&self, host_id: &str, id: &str) {
        let mut guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.get_mut(host_id) {
            if let Some(pos) = entry
                .voice
                .pending_playback_ids
                .iter()
                .position(|x| x == id)
            {
                entry.voice.pending_playback_ids.remove(pos);
            }
            if entry.voice.pending_playback_ids.is_empty() {
                entry.voice.playback_queue.clear();
                entry.dsp.feed_render_reference(&[]);
            }
        }
    }

    /// Suspends both voice and dictation locally (background, lock screen, panel close, disconnect):
    /// flushes local playback queue, stops level meter pump, clears active flags, and releases
    /// all `KeepAwake` leases.
    ///
    /// Returns `(was_voice_active, active_dictation_id)` so callers can notify the daemon if connected.
    pub fn suspend_local(&self, host_id: &str, reason: Option<&str>) -> (bool, Option<String>) {
        let mut guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = guard.get_mut(host_id) else {
            return (false, None);
        };
        let was_voice_active = entry.voice.active;
        let active_dictation_id = if entry.dictation.active {
            entry.dictation.dictation_id.clone()
        } else {
            None
        };

        entry.voice.active = false;
        entry.voice.state = "suspended".to_owned();
        entry.voice.muted = false;
        entry.output_muted = false;
        if let Some(r) = reason.filter(|s| !s.trim().is_empty()) {
            entry.voice.last_error = None;
            let _ = r;
        }
        entry.flush_playback();
        self.release_token(&mut entry.voice.keep_awake_token);

        entry.stop_capture_engine();
        if entry.dictation.active {
            entry.dictation.active = false;
            entry.dictation.state = "cancelled".to_owned();
            entry.dictation.partial_text = None;
            entry.dictation.next_seq = 0;
            entry.dictation.ack_seq = -1;
            entry.dictation.finish_timeout_ms = None;
        }
        self.release_token(&mut entry.dictation.keep_awake_token);
        entry.stop_meter_loop();

        (was_voice_active, active_dictation_id)
    }

    /// Cleans up all active voice/dictation state, playback buffers, level meter loops, and
    /// `KeepAwake` leases when the WebSocket connection closes or the host is removed.
    pub fn cleanup_on_disconnect(&self, host_id: &str) {
        let _ = self.suspend_local(host_id, Some("disconnected"));
    }

    /// Returns a read-only snapshot of realtime voice session state for `host_id`.
    pub fn voice_session_state(&self, host_id: &str) -> VoiceSessionStateDto {
        let guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .get(host_id)
            .map(|e| e.voice.to_dto(f64::from(e.meter.rms())))
            .unwrap_or_else(|| VoiceSessionStateDto {
                state: "idle".to_owned(),
                ..VoiceSessionStateDto::default()
            })
    }

    // -------------------------------------------------------------------------
    // Inbound VoiceSpeech event handler (barge-in flush BEFORE TSX emission!)
    // -------------------------------------------------------------------------

    /// Processes an inbound `VoiceSpeechOutbound` message before it is emitted to TSX.
    ///
    /// Critical invariant: when `voice_input_state` arrives with `state == "interrupted"`,
    /// the local TTS playback queue and pending IDs are flushed IMMEDIATELY inside this call.
    pub fn on_inbound_event(&self, host_id: &str, msg_type: &str, msg: &Value) {
        let payload = msg.get("payload").unwrap_or(msg);
        let mut guard = self.hosts.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard
            .entry(host_id.to_owned())
            .or_insert_with(HostVoiceEntry::new);

        match msg_type {
            "dictation_stream_ack" => {
                let evt_id = payload.get("dictationId").and_then(Value::as_str);
                if entry.dictation.active
                    && evt_id.is_none_or(|id| entry.dictation.dictation_id.as_deref() == Some(id))
                    && let Some(ack_seq) = payload.get("ackSeq").and_then(Value::as_i64)
                    && ack_seq > entry.dictation.ack_seq
                {
                    entry.dictation.ack_seq = ack_seq;
                }
            }
            "dictation_stream_finish_accepted" => {
                let evt_id = payload.get("dictationId").and_then(Value::as_str);
                if entry.dictation.active
                    && evt_id.is_none_or(|id| entry.dictation.dictation_id.as_deref() == Some(id))
                {
                    entry.dictation.state = "finalizing".to_owned();
                    if let Some(timeout_ms) = payload.get("timeoutMs").and_then(Value::as_u64) {
                        entry.dictation.finish_timeout_ms = Some(timeout_ms);
                    }
                }
            }
            "dictation_stream_partial" => {
                let evt_id = payload.get("dictationId").and_then(Value::as_str);
                if entry.dictation.active
                    && evt_id.is_none_or(|id| entry.dictation.dictation_id.as_deref() == Some(id))
                    && let Some(text) = payload.get("text").and_then(Value::as_str)
                {
                    entry.dictation.partial_text = Some(text.to_owned());
                }
            }
            "dictation_stream_final" => {
                let evt_id = payload.get("dictationId").and_then(Value::as_str);
                if !entry.dictation.active
                    || !evt_id.is_none_or(|id| entry.dictation.dictation_id.as_deref() == Some(id))
                {
                    return;
                }
                entry.stop_capture_engine();
                let text = payload
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                entry.dictation.final_text = Some(text);
                entry.dictation.partial_text = None;
                entry.dictation.active = false;
                entry.dictation.state = "final".to_owned();
                entry.dictation.last_error = None;
                self.release_token(&mut entry.dictation.keep_awake_token);
                if !entry.voice.active {
                    entry.meter.reset();
                }
            }
            "dictation_stream_error" => {
                let evt_id = payload.get("dictationId").and_then(Value::as_str);
                if !entry.dictation.active
                    || !evt_id.is_none_or(|id| entry.dictation.dictation_id.as_deref() == Some(id))
                {
                    return;
                }
                entry.stop_capture_engine();
                let code = payload
                    .get("code")
                    .and_then(Value::as_str)
                    .unwrap_or("dictation_error");
                let message = payload
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or(code);
                if let Some(committed) = payload.get("committedText").and_then(Value::as_str) {
                    entry.dictation.partial_text = Some(committed.to_owned());
                }
                entry.dictation.active = false;
                entry.dictation.state = "error".to_owned();
                entry.dictation.last_error = Some(format!("{code}: {message}"));
                self.release_token(&mut entry.dictation.keep_awake_token);
                if !entry.voice.active {
                    entry.meter.reset();
                }
            }
            "voice_input_state" => {
                if let Some(state) = payload.get("state").and_then(Value::as_str) {
                    entry.voice.state = state.to_owned();
                    if let Some(agent_id) = payload.get("agentId").and_then(Value::as_str) {
                        entry.voice.agent_id = Some(agent_id.to_owned());
                    }
                    // BARGE-IN INVARIANT: flush local TTS playback queue IMMEDIATELY on interrupt.
                    if state == "interrupted" {
                        entry.flush_playback();
                    } else if state == "idle" {
                        entry.voice.active = false;
                        entry.flush_playback();
                        self.release_token(&mut entry.voice.keep_awake_token);
                        if !entry.dictation.active {
                            entry.meter.reset();
                        }
                    }
                }
            }
            "transcription_result" => {
                if let Some(text) = payload.get("text").and_then(Value::as_str) {
                    entry.voice.last_transcript = Some(text.to_owned());
                }
                if let Some(agent_id) = payload.get("agentId").and_then(Value::as_str) {
                    entry.voice.agent_id = Some(agent_id.to_owned());
                }
            }
            "assistant_chunk" => {
                if let Some(text) = payload.get("text").and_then(Value::as_str) {
                    entry.voice.last_assistant_text = Some(text.to_owned());
                }
                if let Some(agent_id) = payload.get("agentId").and_then(Value::as_str) {
                    entry.voice.agent_id = Some(agent_id.to_owned());
                }
            }
            "audio_output" => {
                if entry.output_muted {
                    return;
                }
                if let Some(id) = payload.get("id").and_then(Value::as_str) {
                    if entry.voice.pending_playback_ids.len() >= MAX_PENDING_PLAYBACK_IDS {
                        entry.voice.pending_playback_ids.pop_front();
                    }
                    entry.voice.pending_playback_ids.push_back(id.to_owned());
                }
                if let Some(b64) = payload.get("audio").and_then(Value::as_str)
                    && let Ok(bytes) = STANDARD.decode(b64.trim())
                    && let Ok(samples) = pcm16le_bytes_to_i16(&bytes)
                {
                    let from_rate = payload
                        .get("format")
                        .and_then(Value::as_str)
                        .map(parse_rate_from_mime)
                        .unwrap_or(SAMPLE_RATE_HZ);
                    if let Ok(resampled) =
                        resample_mono_pcm16le(&samples, from_rate, SAMPLE_RATE_HZ)
                    {
                        entry.dsp.feed_render_reference(&resampled);
                        push_bounded(
                            &mut entry.voice.playback_queue,
                            &resampled,
                            MAX_PLAYBACK_SAMPLES,
                        );
                    }
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicU32;

    use serde_json::json;

    use super::*;
    use crate::audio_engine::generate_sine_pcm16le;
    use crate::keep_awake::KeepAwakeBackend;

    #[derive(Default)]
    struct CountingKeepAwake {
        enables: AtomicU32,
        disables: AtomicU32,
    }

    impl KeepAwakeBackend for CountingKeepAwake {
        fn enable(&self) {
            self.enables.fetch_add(1, Ordering::SeqCst);
        }

        fn disable(&self) {
            self.disables.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn make_bridge() -> (
        VoiceBridge,
        Arc<KeepAwakeController>,
        Arc<CountingKeepAwake>,
    ) {
        let backend = Arc::new(CountingKeepAwake::default());
        let controller = Arc::new(KeepAwakeController::new(backend.clone()));
        let bridge = VoiceBridge::with_controller(controller.clone());
        (bridge, controller, backend)
    }

    fn sine_b64(freq: f64, ms: u32, rate: u32) -> String {
        let samples = generate_sine_pcm16le(freq, ms, 0.5, rate).unwrap();
        STANDARD.encode(i16_slice_to_pcm16le_bytes(&samples))
    }

    #[test]
    fn dictation_lifecycle_acquires_and_releases_keep_awake_and_tracks_seq() {
        let (bridge, ka, backend) = make_bridge();

        let started = bridge.begin_dictation(
            "h1",
            "dict-1".to_owned(),
            &DictationStartInputDto {
                use_synthetic: Some(true),
                source_rate_hz: Some(48_000),
                ..Default::default()
            },
        );
        assert!(started.active);
        assert_eq!(started.state, "recording");
        assert!(started.keep_awake_active);
        assert_eq!(ka.active_count(), 1);
        assert_eq!(backend.enables.load(Ordering::SeqCst), 1);

        // 48 kHz 100 ms -> resampled to 16 kHz = 1600 samples = 3200 bytes.
        let (did, seq0, chunk0) = bridge
            .prepare_dictation_chunk("h1", &sine_b64(440.0, 100, 48_000), None)
            .unwrap();
        assert_eq!(did, "dict-1");
        assert_eq!(seq0, 0);
        assert_eq!(chunk0.byte_len, 3_200);
        assert!(chunk0.level_rms > 0.2);

        bridge.on_inbound_event(
            "h1",
            "dictation_stream_ack",
            &json!({ "type": "dictation_stream_ack", "payload": { "dictationId": "dict-1", "ackSeq": 0 } }),
        );
        bridge.on_inbound_event(
            "h1",
            "dictation_stream_partial",
            &json!({ "type": "dictation_stream_partial", "payload": { "dictationId": "dict-1", "text": "hello" } }),
        );
        assert_eq!(bridge.dictation_state("h1").ack_seq, 0);
        assert_eq!(
            bridge.dictation_state("h1").partial_text.as_deref(),
            Some("hello")
        );

        let (_, next_seq) = bridge.mark_dictation_finishing("h1").unwrap();
        assert_eq!(next_seq, 1);
        bridge.on_inbound_event(
            "h1",
            "dictation_stream_finish_accepted",
            &json!({ "type": "dictation_stream_finish_accepted", "payload": { "dictationId": "dict-1", "timeoutMs": 11500 } }),
        );
        assert_eq!(bridge.dictation_state("h1").finish_timeout_ms, Some(11500));

        bridge.on_inbound_event(
            "h1",
            "dictation_stream_final",
            &json!({ "type": "dictation_stream_final", "payload": { "dictationId": "dict-1", "text": "hello world" } }),
        );
        let done = bridge.dictation_state("h1");
        assert!(!done.active);
        assert_eq!(done.state, "final");
        assert_eq!(done.final_text.as_deref(), Some("hello world"));
        assert!(!done.keep_awake_active);
        assert_eq!(ka.active_count(), 0);
        assert_eq!(backend.disables.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn dictation_error_preserves_committed_text_and_releases_keep_awake() {
        let (bridge, ka, _) = make_bridge();
        bridge.begin_dictation(
            "h1",
            "dict-err".to_owned(),
            &DictationStartInputDto::default(),
        );
        assert_eq!(ka.active_count(), 1);

        bridge.on_inbound_event(
            "h1",
            "dictation_stream_error",
            &json!({
                "type": "dictation_stream_error",
                "payload": {
                    "dictationId": "dict-err",
                    "code": "worker_crashed",
                    "message": "worker died",
                    "committedText": "partial saved"
                }
            }),
        );
        let st = bridge.dictation_state("h1");
        assert!(!st.active);
        assert_eq!(st.state, "error");
        assert_eq!(st.partial_text.as_deref(), Some("partial saved"));
        assert!(
            st.last_error
                .as_deref()
                .unwrap_or("")
                .contains("worker_crashed")
        );
        assert_eq!(ka.active_count(), 0);
    }

    #[test]
    fn voice_barge_in_flushes_playback_immediately_and_mute_drops_capture() {
        let (bridge, ka, _) = make_bridge();

        bridge.apply_voice_mode_result(
            "h1",
            &VoiceModeResultDto {
                enabled: true,
                request_id: Some("r1".to_owned()),
                agent_id: Some("agent-voice".to_owned()),
                error_code: None,
                error: None,
            },
            Some(true),
        );
        assert!(bridge.voice_session_state("h1").active);
        assert_eq!(ka.active_count(), 1);

        // Mute drops capture silently.
        bridge.set_voice_muted("h1", true);
        let muted_out = bridge
            .prepare_voice_chunk("h1", &sine_b64(440.0, 50, 16_000), None)
            .unwrap();
        assert!(muted_out.is_none());

        bridge.set_voice_muted("h1", false);
        let active_out = bridge
            .prepare_voice_chunk("h1", &sine_b64(440.0, 50, 24_000), Some(24_000))
            .unwrap()
            .expect("chunk must be prepared when unmuted");
        assert_eq!(active_out.byte_len, 1_600);

        // Inbound audio_output queues locally.
        bridge.on_inbound_event(
            "h1",
            "audio_output",
            &json!({
                "type": "audio_output",
                "payload": {
                    "id": "play-1",
                    "audio": sine_b64(330.0, 100, 16_000),
                    "format": "audio/pcm;rate=16000;bits=16",
                    "isLast": false
                }
            }),
        );
        assert_eq!(
            bridge.voice_session_state("h1").queued_playback_bytes,
            3_200
        );
        assert_eq!(
            bridge.voice_session_state("h1").pending_playback_ids,
            vec!["play-1".to_owned()]
        );

        // Barge-in `voice_input_state: interrupted` MUST flush local playback queue immediately.
        bridge.on_inbound_event(
            "h1",
            "voice_input_state",
            &json!({
                "type": "voice_input_state",
                "payload": { "state": "interrupted", "reason": "speech_started" }
            }),
        );
        let after_interrupt = bridge.voice_session_state("h1");
        assert_eq!(after_interrupt.state, "interrupted");
        assert_eq!(after_interrupt.queued_playback_bytes, 0);
        assert!(after_interrupt.pending_playback_ids.is_empty());

        // Disconnect auto-cleanup releases KeepAwake and resets active state.
        bridge.begin_dictation(
            "h1",
            "dict-2".to_owned(),
            &DictationStartInputDto::default(),
        );
        bridge.cleanup_on_disconnect("h1");
        assert!(!bridge.voice_session_state("h1").active);
        assert!(!bridge.dictation_state("h1").active);
        assert_eq!(ka.active_count(), 0);
    }

    #[test]
    fn synthetic_dictation_capture_drives_meter_and_drains_chunks_while_permission_denial_blocks_start()
     {
        let (bridge, ka, _) = make_bridge();

        // 1. Permission denied must fail immediately without holding KeepAwake.
        let denied = bridge
            .start_dictation_capture(
                "h1",
                "dict-denied".to_owned(),
                &DictationStartInputDto {
                    use_synthetic: Some(true),
                    simulate_permission_denied: Some(true),
                    ..Default::default()
                },
            )
            .unwrap_err();
        assert!(denied.contains("ERR_ACCESS_DENIED") || denied.contains("permission_denied"));
        assert_eq!(ka.active_count(), 0);
        assert!(!bridge.dictation_state("h1").active);

        // 2. Explicit synthetic capture starts cleanly, drives shared meter, and drains chunks.
        let (meter, _stop) = bridge.bind_level_meter("h1");
        let (started, _cap_stop) = bridge
            .start_dictation_capture(
                "h1",
                "dict-synth".to_owned(),
                &DictationStartInputDto {
                    use_synthetic: Some(true),
                    source_rate_hz: Some(48_000),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(started.active);
        assert_eq!(ka.active_count(), 1);

        let bytes_pushed = bridge
            .push_synthetic_dictation_sine("h1", 440.0, 150, 0.5, Some(48_000))
            .unwrap();
        assert_eq!(bytes_pushed, 4_800);
        assert!(meter.rms() > 0.2);

        let drained = bridge.drain_dictation_capture_chunks("h1").unwrap();
        assert!(!drained.is_empty());
        assert_eq!(drained[0].0, "dict-synth");
        assert_eq!(drained[0].1, 0);
        let total_bytes: u32 = drained.iter().map(|(_, _, c)| c.byte_len).sum();
        assert_eq!(total_bytes, 4_800);

        // Push tail audio and stop+drain.
        bridge
            .push_synthetic_dictation_sine("h1", 440.0, 50, 0.5, Some(16_000))
            .unwrap();
        let tail = bridge.stop_dictation_capture_and_drain("h1").unwrap();
        assert_eq!(tail.len(), 1);
        assert_eq!(tail[0].1, drained.len() as u64);
        assert_eq!(tail[0].2.byte_len, 1_600);

        let (_, next_seq) = bridge.mark_dictation_finishing("h1").unwrap();
        assert_eq!(next_seq, (drained.len() + 1) as u64);
    }

    #[test]
    fn output_mute_flushes_playback_and_blocks_audio_output_until_restored() {
        let (bridge, _, _) = make_bridge();
        bridge.set_output_muted("h1", true);
        assert!(bridge.output_muted("h1"));

        bridge.on_inbound_event(
            "h1",
            "audio_output",
            &json!({
                "type": "audio_output",
                "payload": {
                    "id": "play-muted",
                    "audio": sine_b64(330.0, 50, 16_000),
                    "format": "audio/pcm;rate=16000;bits=16",
                    "isLast": false
                }
            }),
        );
        assert_eq!(bridge.voice_session_state("h1").queued_playback_bytes, 0);
        assert!(
            bridge
                .voice_session_state("h1")
                .pending_playback_ids
                .is_empty()
        );

        bridge.set_output_muted("h1", false);
        assert!(!bridge.output_muted("h1"));
        bridge.on_inbound_event(
            "h1",
            "audio_output",
            &json!({
                "type": "audio_output",
                "payload": {
                    "id": "play-unmuted",
                    "audio": sine_b64(330.0, 50, 16_000),
                    "format": "audio/pcm;rate=16000;bits=16",
                    "isLast": false
                }
            }),
        );
        assert_eq!(
            bridge.voice_session_state("h1").queued_playback_bytes,
            1_600
        );
    }

    #[test]
    fn suspend_and_disconnect_reset_output_muted() {
        let (bridge, _, _) = make_bridge();

        bridge.set_output_muted("h1", true);
        assert!(bridge.output_muted("h1"));
        let _ = bridge.suspend_local("h1", Some("background"));
        assert!(!bridge.output_muted("h1"));

        // Inbound audio_output must queue again after suspend_local resets output_muted.
        bridge.on_inbound_event(
            "h1",
            "audio_output",
            &json!({
                "type": "audio_output",
                "payload": {
                    "id": "play-after-suspend",
                    "audio": sine_b64(330.0, 50, 16_000),
                    "format": "audio/pcm;rate=16000;bits=16",
                    "isLast": false
                }
            }),
        );
        assert_eq!(
            bridge.voice_session_state("h1").queued_playback_bytes,
            1_600
        );

        // cleanup_on_disconnect must also clear output_muted.
        bridge.set_output_muted("h1", true);
        assert!(bridge.output_muted("h1"));
        bridge.cleanup_on_disconnect("h1");
        assert!(!bridge.output_muted("h1"));
    }
}

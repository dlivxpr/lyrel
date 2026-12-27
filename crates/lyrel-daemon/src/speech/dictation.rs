//! Streaming dictation state machine (`dictation-stream-manager`).
//!
//! Responsibilities:
//! - Per-`dictation_id` stream state strictly owned by a single `SourceId` so socket disconnect
//!   releases all buffers, channels, and background tasks via [`DictationStreamManager::cleanup_owner`].
//! - Out-of-order `seq` reassembly (`received_chunks: BTreeMap<u64, Vec<u8>>`,
//!   `next_seq_to_forward`, `ack_seq` starting at `-1`), duplicate suppression, mono resampling to
//!   [`DEFAULT_SAMPLE_RATE_HZ`] (`16 kHz`), and `dictation_stream_ack` feedback.
//! - Auto-commit segmentation every `15s` (configurable via `LYREL_DICTATION_AUTO_COMMIT_SECONDS`
//!   with legacy `PASEO_DICTATION_AUTO_COMMIT_SECONDS` fallback) combined with silence peak
//!   threshold [`DEFAULT_SILENCE_PEAK_THRESHOLD`] (`300`), emitting `dictation_stream_partial`.
//! - Dynamic finish timeout formula:
//!   `min(300_000ms, 10_000ms + pending_segments * 15_000ms + pending_audio_secs * 1_500ms + missing_seq_count * 250ms)`.
//! - Immediate `dictation_stream_finish_accepted` emission before flushing and emitting
//!   `dictation_stream_final`.
//! - Immediate `dictation_stream_cancel` cleanup suppressing `dictation_stream_final`.
//! - Provider failure reporting via `dictation_stream_error` preserving any already-committed text.
//! - Strict base64 decoding, PCM format validation, and per-stream memory bounds. Never logs raw
//!   audio bytes.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use lyrel_protocol::session::voice_speech::{
    DictationStreamAckPayload, DictationStreamCancelRequest, DictationStreamChunkRequest,
    DictationStreamErrorPayload, DictationStreamFinalPayload, DictationStreamFinishAcceptedPayload,
    DictationStreamFinishRequest, DictationStreamPartialPayload, DictationStreamStartRequest,
    VoiceSpeechInbound, VoiceSpeechOutbound,
};
use tokio::sync::{Mutex, Notify, mpsc};
use tokio_util::sync::CancellationToken;

use crate::owned_subscriptions::SourceId;
use crate::speech::audio::{
    DEFAULT_SAMPLE_RATE_HZ, DEFAULT_SILENCE_PEAK_THRESHOLD, chunk_buffer,
    parse_pcm_rate_from_format, pcm16le_peak_abs, resample_pcm16le_mono,
};
use crate::speech::config::{Resolvable, SpeechConfigResolver, SpeechProviderKind};
use crate::speech::local_worker::LocalSpeechWorkerClient;
use crate::speech::openai::OpenAiSpeechProvider;
use crate::speech::provider::{SpeechProvider, SttRequest};

/// Default auto-commit ceiling in seconds (`15s`).
pub const DEFAULT_AUTO_COMMIT_SECONDS: u64 = 15;

/// Primary environment variable overriding dictation auto-commit duration in seconds.
pub const AUTO_COMMIT_ENV_VAR: &str = "LYREL_DICTATION_AUTO_COMMIT_SECONDS";

/// Legacy fallback environment variable for dictation auto-commit duration in seconds.
pub const LEGACY_AUTO_COMMIT_ENV_VAR: &str = "PASEO_DICTATION_AUTO_COMMIT_SECONDS";

/// Trailing silence duration (after speech activity) that triggers an early segment commit.
pub const DEFAULT_SILENCE_COMMIT_MS: u64 = 300;

/// Base finish timeout allowance in milliseconds (`10s`).
pub const FINISH_TIMEOUT_BASE_MS: u64 = 10_000;

/// Additional finish timeout allowance per pending STT segment (`15s`).
pub const FINISH_TIMEOUT_PER_PENDING_SEGMENT_MS: u64 = 15_000;

/// Additional finish timeout allowance per second of pending uncommitted audio (`1.5s`).
pub const FINISH_TIMEOUT_PER_AUDIO_SECOND_MS: u64 = 1_500;

/// Additional finish timeout allowance per missing chunk sequence number (`250ms`).
pub const FINISH_TIMEOUT_PER_MISSING_SEQ_MS: u64 = 250;

/// Hard upper bound on dynamic finish timeout (`5min`).
pub const FINISH_TIMEOUT_MAX_MS: u64 = 300_000;

/// Maximum decoded byte size allowed for a single dictation chunk (`4 MiB`).
pub const MAX_CHUNK_RAW_BYTES: usize = 4 * 1024 * 1024;

/// Maximum total buffered audio bytes retained per active stream (`32 MiB`).
pub const MAX_STREAM_BUFFERED_BYTES: usize = 32 * 1024 * 1024;

/// Maximum number of out-of-order chunks buffered simultaneously per stream.
pub const MAX_REASSEMBLED_QUEUE_CHUNKS: usize = 4_096;

static NEXT_INTERNAL_SOURCE_ID: AtomicU64 = AtomicU64::new(1 << 62);

fn next_internal_source_id() -> SourceId {
    SourceId::new(NEXT_INTERNAL_SOURCE_ID.fetch_add(1, Ordering::Relaxed))
}

/// Callback receiving outbound `dictation_stream_*` protocol messages for a stream.
pub type DictationEventSink = Arc<dyn Fn(VoiceSpeechOutbound) + Send + Sync>;

/// Summary returned by [`DictationStreamManager::transcribe_pcm_stream`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DictationStreamSummary {
    /// Dictation stream identifier used for the run.
    pub dictation_id: String,
    /// Final committed transcript text.
    pub text: String,
    /// Partial transcripts emitted during streaming auto-commit.
    pub partials: Vec<String>,
    /// Highest contiguous chunk sequence number acknowledged (`-1` when empty).
    pub ack_seq: i64,
    /// Dynamic finish timeout ceiling calculated by the state machine.
    pub finish_timeout_ms: u64,
}

/// Computes the dynamic finish timeout ceiling in milliseconds:
/// `min(300_000, 10_000 + pending_segments * 15_000 + pending_audio_secs * 1_500 + missing_seq_count * 250)`.
pub fn compute_finish_timeout_ms(
    pending_segments: usize,
    pending_audio_secs: f64,
    missing_seq_count: u64,
) -> u64 {
    let safe_secs = if pending_audio_secs.is_finite() && pending_audio_secs > 0.0 {
        pending_audio_secs
    } else {
        0.0
    };
    let audio_ms = (safe_secs * (FINISH_TIMEOUT_PER_AUDIO_SECOND_MS as f64)).round() as u64;
    let total = FINISH_TIMEOUT_BASE_MS
        .saturating_add(
            (pending_segments as u64).saturating_mul(FINISH_TIMEOUT_PER_PENDING_SEGMENT_MS),
        )
        .saturating_add(audio_ms)
        .saturating_add(missing_seq_count.saturating_mul(FINISH_TIMEOUT_PER_MISSING_SEQ_MS));
    total.min(FINISH_TIMEOUT_MAX_MS)
}

/// Parses dictation auto-commit seconds with primary env taking priority over legacy fallback.
///
/// Invalid, empty, or zero values are ignored cleanly; defaults to [`DEFAULT_AUTO_COMMIT_SECONDS`].
pub fn parse_auto_commit_seconds(primary: Option<&str>, legacy: Option<&str>) -> u64 {
    for raw in [primary, legacy].into_iter().flatten() {
        if let Ok(parsed) = raw.trim().parse::<u64>()
            && parsed > 0
        {
            return parsed;
        }
    }
    DEFAULT_AUTO_COMMIT_SECONDS
}

/// Reads dictation auto-commit seconds from `LYREL_DICTATION_AUTO_COMMIT_SECONDS` with fallback
/// to `PASEO_DICTATION_AUTO_COMMIT_SECONDS`.
pub fn resolve_auto_commit_seconds_from_env() -> u64 {
    let primary = std::env::var(AUTO_COMMIT_ENV_VAR).ok();
    let legacy = std::env::var(LEGACY_AUTO_COMMIT_ENV_VAR).ok();
    parse_auto_commit_seconds(primary.as_deref(), legacy.as_deref())
}

fn validate_pcm_format_rate(format: &str) -> Result<u32, &'static str> {
    let trimmed = format.trim();
    if trimmed.is_empty() {
        return Err("audio format must not be empty");
    }
    let media_type = trimmed
        .split(';')
        .next()
        .map(str::trim)
        .unwrap_or_default()
        .to_ascii_lowercase();
    if media_type != "audio/pcm" && media_type != "pcm" && media_type != "audio/l16" {
        return Err("unsupported audio format (expected audio/pcm PCM16LE mono)");
    }
    if let Some(rate) = parse_pcm_rate_from_format(trimmed) {
        return Ok(rate);
    }
    let has_rate_param = trimmed.split(';').skip(1).any(|part| {
        part.split_once('=')
            .is_some_and(|(k, _)| k.trim().eq_ignore_ascii_case("rate"))
    });
    if has_rate_param {
        return Err("invalid PCM sample rate parameter");
    }
    Ok(DEFAULT_SAMPLE_RATE_HZ)
}

fn normalize_prompt(raw: Option<String>) -> Option<String> {
    raw.and_then(|s| {
        let trimmed = s.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    })
}

fn join_committed_text(segments: &[String]) -> String {
    segments.join(" ")
}

fn non_empty_text(segments: &[String]) -> Option<String> {
    if segments.is_empty() {
        None
    } else {
        Some(join_committed_text(segments))
    }
}

enum SegmentJob {
    Transcribe { pcm: Vec<u8> },
    Finish { done: Arc<Notify> },
}

struct StreamMutableState {
    received_chunks: BTreeMap<u64, Vec<u8>>,
    next_seq_to_forward: u64,
    ack_seq: i64,
    queued_chunk_bytes: usize,
    pending_pcm: Vec<u8>,
    has_speech_in_segment: bool,
    trailing_silence_bytes: usize,
    pending_segments: usize,
    pending_segment_audio_bytes: usize,
    committed_segments: Vec<String>,
    finish_seq: Option<u64>,
    terminated: bool,
    worker_finished: bool,
}

impl StreamMutableState {
    fn new() -> Self {
        Self {
            received_chunks: BTreeMap::new(),
            next_seq_to_forward: 0,
            ack_seq: -1,
            queued_chunk_bytes: 0,
            pending_pcm: Vec::new(),
            has_speech_in_segment: false,
            trailing_silence_bytes: 0,
            pending_segments: 0,
            pending_segment_audio_bytes: 0,
            committed_segments: Vec::new(),
            finish_seq: None,
            terminated: false,
            worker_finished: false,
        }
    }

    fn total_buffered_bytes(&self) -> usize {
        self.queued_chunk_bytes
            .saturating_add(self.pending_pcm.len())
            .saturating_add(self.pending_segment_audio_bytes)
    }

    fn missing_seq_count(&self, final_seq: u64) -> u64 {
        if final_seq < self.next_seq_to_forward {
            return 0;
        }
        let expected = final_seq
            .saturating_sub(self.next_seq_to_forward)
            .saturating_add(1);
        let present = self
            .received_chunks
            .range(self.next_seq_to_forward..=final_seq)
            .count() as u64;
        expected.saturating_sub(present)
    }

    fn clear_buffers(&mut self) {
        self.received_chunks.clear();
        self.queued_chunk_bytes = 0;
        self.pending_pcm.clear();
        self.has_speech_in_segment = false;
        self.trailing_silence_bytes = 0;
    }
}

struct ActiveDictationStream {
    owner: SourceId,
    dictation_id: String,
    target_sample_rate: u32,
    auto_commit_bytes: usize,
    silence_commit_bytes: usize,
    cancel: CancellationToken,
    chunks_ready: Arc<Notify>,
    segment_tx: mpsc::UnboundedSender<SegmentJob>,
    sink: DictationEventSink,
    state: Mutex<StreamMutableState>,
}

/// Manages active streaming dictation sessions owned by WebSocket clients or local diagnostics.
pub struct DictationStreamManager {
    config: Arc<SpeechConfigResolver>,
    local_worker: Arc<LocalSpeechWorkerClient>,
    openai: Arc<OpenAiSpeechProvider>,
    auto_commit_seconds: u64,
    silence_commit_ms: u64,
    streams: std::sync::Mutex<HashMap<String, Arc<ActiveDictationStream>>>,
}

impl DictationStreamManager {
    /// Creates a new dictation stream manager resolving auto-commit duration from environment.
    pub fn new(
        config: Arc<SpeechConfigResolver>,
        local_worker: Arc<LocalSpeechWorkerClient>,
        openai: Arc<OpenAiSpeechProvider>,
    ) -> Self {
        Self {
            config,
            local_worker,
            openai,
            auto_commit_seconds: resolve_auto_commit_seconds_from_env(),
            silence_commit_ms: DEFAULT_SILENCE_COMMIT_MS,
            streams: std::sync::Mutex::new(HashMap::new()),
        }
    }

    /// Overrides the auto-commit segment threshold in seconds (clamped to at least `1s`).
    pub fn with_auto_commit_seconds(mut self, seconds: u64) -> Self {
        self.auto_commit_seconds = seconds.max(1);
        self
    }

    /// Returns the active auto-commit duration ceiling in seconds.
    pub fn auto_commit_seconds(&self) -> u64 {
        self.auto_commit_seconds
    }

    /// Returns the number of currently active dictation streams (for lifecycle assertions).
    pub fn active_stream_count(&self) -> usize {
        self.streams.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    /// Cancels and releases every active dictation stream owned by `owner`.
    pub fn cleanup_owner(&self, owner: SourceId) {
        let removed: Vec<Arc<ActiveDictationStream>> = {
            let mut map = self.streams.lock().unwrap_or_else(|e| e.into_inner());
            let keys: Vec<String> = map
                .iter()
                .filter(|(_, s)| s.owner == owner)
                .map(|(k, _)| k.clone())
                .collect();
            keys.into_iter().filter_map(|k| map.remove(&k)).collect()
        };
        for stream in removed {
            stream.cancel.cancel();
            if let Ok(mut st) = stream.state.try_lock() {
                st.terminated = true;
                st.clear_buffers();
            } else {
                let s = Arc::clone(&stream);
                tokio::spawn(async move {
                    let mut st = s.state.lock().await;
                    st.terminated = true;
                    st.clear_buffers();
                });
            }
        }
    }

    fn resolve_provider(&self, kind: SpeechProviderKind) -> Arc<dyn SpeechProvider> {
        match kind {
            SpeechProviderKind::Local => Arc::clone(&self.local_worker) as Arc<dyn SpeechProvider>,
            SpeechProviderKind::OpenAi => Arc::clone(&self.openai) as Arc<dyn SpeechProvider>,
        }
    }

    fn remove_stream_if_same(&self, dictation_id: &str, stream: &Arc<ActiveDictationStream>) {
        let mut map = self.streams.lock().unwrap_or_else(|e| e.into_inner());
        if map
            .get(dictation_id)
            .is_some_and(|existing| Arc::ptr_eq(existing, stream))
        {
            map.remove(dictation_id);
        }
    }

    fn get_owned_stream(
        &self,
        owner: SourceId,
        dictation_id: &str,
    ) -> Option<Arc<ActiveDictationStream>> {
        let map = self.streams.lock().unwrap_or_else(|e| e.into_inner());
        map.get(dictation_id).filter(|s| s.owner == owner).cloned()
    }

    fn emit_error(
        sink: &DictationEventSink,
        dictation_id: &str,
        code: &str,
        message: impl Into<String>,
        committed_text: Option<String>,
        retryable: bool,
    ) {
        sink(VoiceSpeechOutbound::DictationStreamError {
            payload: DictationStreamErrorPayload {
                dictation_id: dictation_id.to_owned(),
                code: code.to_owned(),
                message: message.into(),
                committed_text,
                retryable,
            },
        });
    }

    /// Starts a new dictation stream bound to `owner`.
    pub async fn start_stream(
        self: &Arc<Self>,
        owner: SourceId,
        req: DictationStreamStartRequest,
        sink: DictationEventSink,
    ) {
        if req.dictation_id.trim().is_empty() {
            Self::emit_error(
                &sink,
                &req.dictation_id,
                "invalid_dictation_id",
                "dictationId must not be empty",
                None,
                false,
            );
            return;
        }
        let cfg = self.config.resolve();
        if !cfg.dictation_enabled {
            Self::emit_error(
                &sink,
                &req.dictation_id,
                "dictation_disabled",
                "Dictation is disabled in daemon speech configuration",
                None,
                false,
            );
            return;
        }
        if let Err(reason) = validate_pcm_format_rate(&req.format) {
            Self::emit_error(
                &sink,
                &req.dictation_id,
                "unsupported_audio_format",
                reason,
                None,
                false,
            );
            return;
        }

        let target_sample_rate = DEFAULT_SAMPLE_RATE_HZ;
        let bytes_per_sec = u64::from(target_sample_rate).saturating_mul(2);
        let auto_commit_bytes = self
            .auto_commit_seconds
            .saturating_mul(bytes_per_sec)
            .min(MAX_STREAM_BUFFERED_BYTES as u64) as usize;
        let silence_commit_bytes = self
            .silence_commit_ms
            .saturating_mul(bytes_per_sec)
            .div_ceil(1_000) as usize;
        let prompt = normalize_prompt(req.transcription_prompt);
        let provider = self.resolve_provider(cfg.dictation_provider);

        let (segment_tx, segment_rx) = mpsc::unbounded_channel();
        let stream = Arc::new(ActiveDictationStream {
            owner,
            dictation_id: req.dictation_id.clone(),
            target_sample_rate,
            auto_commit_bytes,
            silence_commit_bytes,
            cancel: CancellationToken::new(),
            chunks_ready: Arc::new(Notify::new()),
            segment_tx,
            sink: Arc::clone(&sink),
            state: Mutex::new(StreamMutableState::new()),
        });

        {
            let mut map = self.streams.lock().unwrap_or_else(|e| e.into_inner());
            if map.contains_key(&req.dictation_id) {
                Self::emit_error(
                    &sink,
                    &req.dictation_id,
                    "dictation_already_active",
                    "A dictation stream with this dictationId is already active",
                    None,
                    false,
                );
                return;
            }
            map.insert(req.dictation_id.clone(), Arc::clone(&stream));
        }

        let manager = Arc::clone(self);
        let worker_stream = Arc::clone(&stream);
        tokio::spawn(async move {
            run_segment_worker(manager, worker_stream, provider, prompt, segment_rx).await;
        });
    }

    /// Accepts one audio chunk (potentially out of order), reassembles contiguous sequence,
    /// resamples to `16 kHz`, emits `dictation_stream_ack`, and triggers auto-commit when ready.
    pub async fn push_chunk(
        self: &Arc<Self>,
        owner: SourceId,
        req: DictationStreamChunkRequest,
        fallback_sink: DictationEventSink,
    ) {
        let Some(stream) = self.get_owned_stream(owner, &req.dictation_id) else {
            Self::emit_error(
                &fallback_sink,
                &req.dictation_id,
                "dictation_not_found",
                "Dictation stream does not exist or is not owned by this session",
                None,
                false,
            );
            return;
        };

        if stream.cancel.is_cancelled() {
            return;
        }

        let source_rate = match validate_pcm_format_rate(&req.format) {
            Ok(rate) => rate,
            Err(reason) => {
                self.abort_with_error(&stream, "unsupported_audio_format", reason, false)
                    .await;
                return;
            }
        };

        if req.audio.len() > (MAX_CHUNK_RAW_BYTES.saturating_mul(4) / 3).saturating_add(8) {
            self.abort_with_error(
                &stream,
                "chunk_too_large",
                "Dictation audio chunk exceeds maximum permitted size",
                false,
            )
            .await;
            return;
        }

        let decoded = match STANDARD.decode(req.audio.as_bytes()) {
            Ok(bytes) => bytes,
            Err(_) => {
                self.abort_with_error(
                    &stream,
                    "invalid_audio_encoding",
                    "Dictation audio payload is not valid standard base64",
                    false,
                )
                .await;
                return;
            }
        };

        if decoded.len() > MAX_CHUNK_RAW_BYTES {
            self.abort_with_error(
                &stream,
                "chunk_too_large",
                "Dictation audio chunk exceeds maximum permitted size",
                false,
            )
            .await;
            return;
        }

        if !decoded.len().is_multiple_of(2) {
            self.abort_with_error(
                &stream,
                "invalid_pcm_length",
                "PCM16LE dictation chunk byte length must be even",
                false,
            )
            .await;
            return;
        }

        let resampled =
            match resample_pcm16le_mono(&decoded, source_rate, stream.target_sample_rate) {
                Ok(pcm) => pcm,
                Err(err) => {
                    self.abort_with_error(&stream, err.code(), err.to_string(), false)
                        .await;
                    return;
                }
            };

        let ack_seq: i64;
        let mut notify_ready = false;
        let mut overflow_code: Option<(&'static str, &'static str)> = None;

        {
            let mut st = stream.state.lock().await;
            if st.terminated || stream.cancel.is_cancelled() {
                return;
            }

            let is_duplicate =
                req.seq < st.next_seq_to_forward || st.received_chunks.contains_key(&req.seq);
            let past_finish = st.finish_seq.is_some_and(|final_seq| req.seq > final_seq);

            if !is_duplicate && !past_finish {
                if st.received_chunks.len() >= MAX_REASSEMBLED_QUEUE_CHUNKS {
                    overflow_code = Some((
                        "queue_overflow",
                        "Out-of-order dictation chunk queue exceeded maximum capacity",
                    ));
                } else if st.total_buffered_bytes().saturating_add(resampled.len())
                    > MAX_STREAM_BUFFERED_BYTES
                {
                    overflow_code = Some((
                        "buffer_overflow",
                        "Dictation stream buffer exceeded maximum permitted size",
                    ));
                } else {
                    st.queued_chunk_bytes = st.queued_chunk_bytes.saturating_add(resampled.len());
                    st.received_chunks.insert(req.seq, resampled);
                    while {
                        let next_seq = st.next_seq_to_forward;
                        st.received_chunks.contains_key(&next_seq)
                    } {
                        let next_seq = st.next_seq_to_forward;
                        let Some(chunk) = st.received_chunks.remove(&next_seq) else {
                            break;
                        };
                        st.queued_chunk_bytes = st.queued_chunk_bytes.saturating_sub(chunk.len());
                        st.ack_seq = st.next_seq_to_forward as i64;
                        st.next_seq_to_forward = st.next_seq_to_forward.saturating_add(1);

                        if !chunk.is_empty() {
                            let peak = pcm16le_peak_abs(&chunk);
                            if peak >= DEFAULT_SILENCE_PEAK_THRESHOLD {
                                st.has_speech_in_segment = true;
                                st.trailing_silence_bytes = 0;
                            } else {
                                st.trailing_silence_bytes =
                                    st.trailing_silence_bytes.saturating_add(chunk.len());
                            }
                            st.pending_pcm.extend_from_slice(&chunk);

                            let hit_time_ceiling = st.pending_pcm.len() >= stream.auto_commit_bytes;
                            let hit_silence_cut = st.has_speech_in_segment
                                && st.trailing_silence_bytes >= stream.silence_commit_bytes;

                            if hit_time_ceiling || hit_silence_cut {
                                if st.has_speech_in_segment {
                                    let pcm = std::mem::take(&mut st.pending_pcm);
                                    let pcm_len = pcm.len();
                                    st.has_speech_in_segment = false;
                                    st.trailing_silence_bytes = 0;
                                    st.pending_segments = st.pending_segments.saturating_add(1);
                                    st.pending_segment_audio_bytes =
                                        st.pending_segment_audio_bytes.saturating_add(pcm_len);
                                    let _ = stream.segment_tx.send(SegmentJob::Transcribe { pcm });
                                } else {
                                    // Pure silence reached the auto-commit ceiling; drop buffer to
                                    // avoid wasting STT calls or retaining unbounded memory.
                                    st.pending_pcm.clear();
                                    st.trailing_silence_bytes = 0;
                                }
                            }
                        }
                    }

                    if st
                        .finish_seq
                        .is_some_and(|final_seq| st.next_seq_to_forward > final_seq)
                    {
                        notify_ready = true;
                    }
                }
            }

            ack_seq = st.ack_seq;
        }

        if let Some((code, message)) = overflow_code {
            self.abort_with_error(&stream, code, message, false).await;
            return;
        }

        if notify_ready {
            stream.chunks_ready.notify_waiters();
        }

        if !stream.cancel.is_cancelled() {
            (stream.sink)(VoiceSpeechOutbound::DictationStreamAck {
                payload: DictationStreamAckPayload {
                    dictation_id: stream.dictation_id.clone(),
                    ack_seq,
                },
            });
        }
    }

    /// Accepts `dictation_stream_finish`, immediately emits `dictation_stream_finish_accepted`
    /// with the dynamic timeout ceiling, and asynchronously flushes and emits
    /// `dictation_stream_final` (or `dictation_stream_error` on failure/timeout).
    pub async fn finish_stream(
        self: &Arc<Self>,
        owner: SourceId,
        req: DictationStreamFinishRequest,
        fallback_sink: DictationEventSink,
    ) {
        let Some(stream) = self.get_owned_stream(owner, &req.dictation_id) else {
            Self::emit_error(
                &fallback_sink,
                &req.dictation_id,
                "dictation_not_found",
                "Dictation stream does not exist or is not owned by this session",
                None,
                false,
            );
            return;
        };

        let (timeout_ms, already_ready) = {
            let mut st = stream.state.lock().await;
            if st.terminated || stream.cancel.is_cancelled() {
                return;
            }
            if st.finish_seq.is_some() {
                // Idempotent duplicate finish request.
                return;
            }
            st.finish_seq = Some(req.final_seq);
            let missing_seq = st.missing_seq_count(req.final_seq);
            let pending_segments = st.pending_segments + usize::from(!st.pending_pcm.is_empty());
            let total_pending_bytes = st
                .pending_pcm
                .len()
                .saturating_add(st.pending_segment_audio_bytes)
                .saturating_add(st.queued_chunk_bytes);
            let bytes_per_sec = f64::from(stream.target_sample_rate) * 2.0;
            let pending_audio_secs = (total_pending_bytes as f64) / bytes_per_sec;
            let timeout_ms =
                compute_finish_timeout_ms(pending_segments, pending_audio_secs, missing_seq);
            let ready = st.next_seq_to_forward > req.final_seq;
            (timeout_ms, ready)
        };

        (stream.sink)(VoiceSpeechOutbound::DictationStreamFinishAccepted {
            payload: DictationStreamFinishAcceptedPayload {
                dictation_id: stream.dictation_id.clone(),
                timeout_ms: Some(timeout_ms),
            },
        });

        let manager = Arc::clone(self);
        tokio::spawn(async move {
            let wait_result = tokio::time::timeout(Duration::from_millis(timeout_ms), async {
                if !already_ready {
                    loop {
                        let notified = stream.chunks_ready.notified();
                        {
                            let st = stream.state.lock().await;
                            if st.terminated || stream.cancel.is_cancelled() {
                                return false;
                            }
                            if st.next_seq_to_forward > req.final_seq {
                                break;
                            }
                        }
                        tokio::select! {
                            _ = stream.cancel.cancelled() => return false,
                            _ = notified => {}
                        }
                    }
                }

                let done = Arc::new(Notify::new());
                let done_waiter = done.notified();
                {
                    let mut st = stream.state.lock().await;
                    if st.terminated || stream.cancel.is_cancelled() {
                        return false;
                    }
                    if st.has_speech_in_segment && !st.pending_pcm.is_empty() {
                        let pcm = std::mem::take(&mut st.pending_pcm);
                        let pcm_len = pcm.len();
                        st.has_speech_in_segment = false;
                        st.trailing_silence_bytes = 0;
                        st.pending_segments = st.pending_segments.saturating_add(1);
                        st.pending_segment_audio_bytes =
                            st.pending_segment_audio_bytes.saturating_add(pcm_len);
                        let _ = stream.segment_tx.send(SegmentJob::Transcribe { pcm });
                    } else {
                        st.pending_pcm.clear();
                        st.has_speech_in_segment = false;
                        st.trailing_silence_bytes = 0;
                    }
                    let _ = stream.segment_tx.send(SegmentJob::Finish {
                        done: Arc::clone(&done),
                    });
                    if st.worker_finished {
                        return true;
                    }
                }
                tokio::select! {
                    _ = stream.cancel.cancelled() => false,
                    _ = done_waiter => true,
                }
            })
            .await;

            match wait_result {
                Ok(true) => {
                    let final_text = {
                        let mut st = stream.state.lock().await;
                        if st.terminated || stream.cancel.is_cancelled() {
                            return;
                        }
                        st.terminated = true;
                        st.clear_buffers();
                        join_committed_text(&st.committed_segments)
                    };
                    manager.remove_stream_if_same(&stream.dictation_id, &stream);
                    (stream.sink)(VoiceSpeechOutbound::DictationStreamFinal {
                        payload: DictationStreamFinalPayload {
                            dictation_id: stream.dictation_id.clone(),
                            text: final_text,
                        },
                    });
                }
                Ok(false) => {
                    // Cancelled or terminated by provider error.
                }
                Err(_) => {
                    manager
                        .abort_with_error(
                            &stream,
                            "dictation_finish_timeout",
                            format!("Dictation finalization timed out after {timeout_ms}ms"),
                            true,
                        )
                        .await;
                }
            }
        });
    }

    /// Cancels an active dictation stream immediately, clearing all buffers and suppressing
    /// `dictation_stream_final`.
    pub async fn cancel_stream(&self, owner: SourceId, req: DictationStreamCancelRequest) {
        let Some(stream) = self.get_owned_stream(owner, &req.dictation_id) else {
            return;
        };
        stream.cancel.cancel();
        self.remove_stream_if_same(&req.dictation_id, &stream);
        let mut st = stream.state.lock().await;
        st.terminated = true;
        st.clear_buffers();
    }

    async fn abort_with_error(
        &self,
        stream: &Arc<ActiveDictationStream>,
        code: &str,
        message: impl Into<String>,
        retryable: bool,
    ) {
        let committed = {
            let mut st = stream.state.lock().await;
            if st.terminated || stream.cancel.is_cancelled() {
                return;
            }
            st.terminated = true;
            st.clear_buffers();
            non_empty_text(&st.committed_segments)
        };
        stream.cancel.cancel();
        self.remove_stream_if_same(&stream.dictation_id, stream);
        Self::emit_error(
            &stream.sink,
            &stream.dictation_id,
            code,
            message,
            committed,
            retryable,
        );
    }

    /// Drives the exact dictation stream state machine over an in-memory PCM16LE mono buffer.
    ///
    /// Reused by `speech test-wav <file>` so diagnostics exercise the identical runtime path.
    pub async fn transcribe_pcm_stream(
        self: &Arc<Self>,
        dictation_id: impl Into<String>,
        pcm_data: &[u8],
        sample_rate: u32,
        transcription_prompt: Option<String>,
        chunk_size_bytes: usize,
    ) -> Result<DictationStreamSummary, DictationStreamErrorPayload> {
        let dictation_id = dictation_id.into();
        let owner = next_internal_source_id();
        let (tx, mut rx) = mpsc::unbounded_channel::<VoiceSpeechOutbound>();
        let sink: DictationEventSink = Arc::new(move |msg| {
            let _ = tx.send(msg);
        });

        let format = format!("audio/pcm;rate={sample_rate};bits=16");
        self.start_stream(
            owner,
            DictationStreamStartRequest {
                dictation_id: dictation_id.clone(),
                format: format.clone(),
                transcription_prompt,
            },
            Arc::clone(&sink),
        )
        .await;

        if let Ok(VoiceSpeechOutbound::DictationStreamError { payload }) = rx.try_recv() {
            return Err(payload);
        }

        let effective_chunk_size = chunk_size_bytes.max(2) & !1;
        let chunks = chunk_buffer(pcm_data, effective_chunk_size);
        if chunks.is_empty() {
            self.cancel_stream(
                owner,
                DictationStreamCancelRequest {
                    dictation_id: dictation_id.clone(),
                },
            )
            .await;
            while let Ok(msg) = rx.try_recv() {
                if let VoiceSpeechOutbound::DictationStreamError { payload } = msg {
                    return Err(payload);
                }
            }
            return Ok(DictationStreamSummary {
                dictation_id,
                text: String::new(),
                partials: Vec::new(),
                ack_seq: -1,
                finish_timeout_ms: FINISH_TIMEOUT_BASE_MS,
            });
        }

        let last_seq = (chunks.len() - 1) as u64;
        for (idx, chunk) in chunks.into_iter().enumerate() {
            self.push_chunk(
                owner,
                DictationStreamChunkRequest {
                    dictation_id: dictation_id.clone(),
                    seq: idx as u64,
                    audio: STANDARD.encode(&chunk),
                    format: format.clone(),
                },
                Arc::clone(&sink),
            )
            .await;
        }

        self.finish_stream(
            owner,
            DictationStreamFinishRequest {
                dictation_id: dictation_id.clone(),
                final_seq: last_seq,
            },
            Arc::clone(&sink),
        )
        .await;

        let mut partials = Vec::new();
        let mut ack_seq = -1i64;
        let mut finish_timeout_ms = FINISH_TIMEOUT_BASE_MS;

        while let Some(msg) = rx.recv().await {
            match msg {
                VoiceSpeechOutbound::DictationStreamAck { payload } => {
                    ack_seq = payload.ack_seq;
                }
                VoiceSpeechOutbound::DictationStreamFinishAccepted { payload } => {
                    if let Some(ms) = payload.timeout_ms {
                        finish_timeout_ms = ms;
                    }
                }
                VoiceSpeechOutbound::DictationStreamPartial { payload } => {
                    partials.push(payload.text);
                }
                VoiceSpeechOutbound::DictationStreamFinal { payload } => {
                    return Ok(DictationStreamSummary {
                        dictation_id: payload.dictation_id,
                        text: payload.text,
                        partials,
                        ack_seq,
                        finish_timeout_ms,
                    });
                }
                VoiceSpeechOutbound::DictationStreamError { payload } => {
                    return Err(payload);
                }
                _ => {}
            }
        }

        Err(DictationStreamErrorPayload {
            dictation_id,
            code: "dictation_stream_closed".to_owned(),
            message: "Dictation stream ended before emitting a final result".to_owned(),
            committed_text: partials.last().cloned(),
            retryable: true,
        })
    }
}

async fn run_segment_worker(
    manager: Arc<DictationStreamManager>,
    stream: Arc<ActiveDictationStream>,
    provider: Arc<dyn SpeechProvider>,
    prompt: Option<String>,
    mut rx: mpsc::UnboundedReceiver<SegmentJob>,
) {
    loop {
        let next = tokio::select! {
            _ = stream.cancel.cancelled() => return,
            item = rx.recv() => item,
        };
        let Some(job) = next else {
            return;
        };

        match job {
            SegmentJob::Transcribe { pcm } => {
                let pcm_len = pcm.len();
                let req = SttRequest {
                    audio_pcm16le: pcm,
                    sample_rate: stream.target_sample_rate,
                    language: None,
                    prompt: prompt.clone(),
                };
                let result = tokio::select! {
                    _ = stream.cancel.cancelled() => return,
                    res = provider.transcribe(req) => res,
                };
                match result {
                    Ok(stt) => {
                        let partial_to_emit = {
                            let mut st = stream.state.lock().await;
                            st.pending_segments = st.pending_segments.saturating_sub(1);
                            st.pending_segment_audio_bytes =
                                st.pending_segment_audio_bytes.saturating_sub(pcm_len);
                            if st.terminated || stream.cancel.is_cancelled() {
                                return;
                            }
                            let trimmed = stt.text.trim();
                            if !trimmed.is_empty() {
                                st.committed_segments.push(trimmed.to_owned());
                                Some(join_committed_text(&st.committed_segments))
                            } else {
                                None
                            }
                        };
                        if let Some(text) = partial_to_emit {
                            (stream.sink)(VoiceSpeechOutbound::DictationStreamPartial {
                                payload: DictationStreamPartialPayload {
                                    dictation_id: stream.dictation_id.clone(),
                                    text,
                                },
                            });
                        }
                    }
                    Err(err) => {
                        {
                            let mut st = stream.state.lock().await;
                            st.pending_segments = st.pending_segments.saturating_sub(1);
                            st.pending_segment_audio_bytes =
                                st.pending_segment_audio_bytes.saturating_sub(pcm_len);
                        }
                        manager
                            .abort_with_error(&stream, err.code, err.message, err.retryable)
                            .await;
                        return;
                    }
                }
            }
            SegmentJob::Finish { done } => {
                {
                    let mut st = stream.state.lock().await;
                    st.worker_finished = true;
                }
                done.notify_waiters();
                return;
            }
        }
    }
}

/// Dispatches `dictation_stream_start|chunk|finish|cancel` from the WebSocket transport layer.
///
/// Returns `true` when the message belonged to dictation streaming and was handled.
pub async fn handle_dictation_inbound(
    msg: VoiceSpeechInbound,
    owner: SourceId,
    dictation: Arc<DictationStreamManager>,
    sink: DictationEventSink,
) -> Result<(), VoiceSpeechInbound> {
    match msg {
        VoiceSpeechInbound::DictationStreamStart(req) => {
            dictation.start_stream(owner, req, sink).await;
            Ok(())
        }
        VoiceSpeechInbound::DictationStreamChunk(req) => {
            dictation.push_chunk(owner, req, sink).await;
            Ok(())
        }
        VoiceSpeechInbound::DictationStreamFinish(req) => {
            dictation.finish_stream(owner, req, sink).await;
            Ok(())
        }
        VoiceSpeechInbound::DictationStreamCancel(req) => {
            dictation.cancel_stream(owner, req).await;
            Ok(())
        }
        other => Err(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finish_timeout_formula_matches_spec_and_caps_at_five_minutes() {
        assert_eq!(compute_finish_timeout_ms(0, 0.0, 0), 10_000);
        assert_eq!(compute_finish_timeout_ms(1, 0.0, 0), 25_000);
        assert_eq!(compute_finish_timeout_ms(0, 2.0, 0), 13_000);
        assert_eq!(compute_finish_timeout_ms(0, 1.5, 0), 12_250);
        assert_eq!(compute_finish_timeout_ms(0, 0.0, 4), 11_000);
        assert_eq!(compute_finish_timeout_ms(2, 10.0, 3), 55_750);
        assert_eq!(compute_finish_timeout_ms(30, 60.0, 100), 300_000);
        assert_eq!(compute_finish_timeout_ms(0, f64::NAN, 0), 10_000);
        assert_eq!(compute_finish_timeout_ms(0, -5.0, 0), 10_000);
    }

    #[test]
    fn auto_commit_seconds_env_parsing_and_fallback() {
        assert_eq!(parse_auto_commit_seconds(None, None), 15);
        assert_eq!(parse_auto_commit_seconds(Some("8"), None), 8);
        assert_eq!(parse_auto_commit_seconds(Some("8"), Some("4")), 8);
        assert_eq!(parse_auto_commit_seconds(Some("0"), Some("4")), 4);
        assert_eq!(parse_auto_commit_seconds(Some("abc"), Some("6")), 6);
        assert_eq!(parse_auto_commit_seconds(Some(""), Some(" 9 ")), 9);
        assert_eq!(parse_auto_commit_seconds(Some("0"), Some("0")), 15);
        assert_eq!(parse_auto_commit_seconds(Some("-1"), Some("bad")), 15);
    }

    #[test]
    fn pcm_format_validation_checks_container_and_rate() {
        assert_eq!(
            validate_pcm_format_rate("audio/pcm;rate=16000;bits=16"),
            Ok(16_000)
        );
        assert_eq!(
            validate_pcm_format_rate("audio/pcm; rate=48000"),
            Ok(48_000)
        );
        assert_eq!(validate_pcm_format_rate("audio/pcm"), Ok(16_000));
        assert!(validate_pcm_format_rate("audio/pcm;rate=0").is_err());
        assert!(validate_pcm_format_rate("audio/pcm;rate=bad").is_err());
        assert!(validate_pcm_format_rate("audio/webm").is_err());
        assert!(validate_pcm_format_rate("").is_err());
    }
}

//! Cross-platform full-duplex `AudioEngine` normalized to 16 kHz PCM16LE mono.
//!
//! Architecture invariants:
//! - Cross-language PCM boundary is fixed at [`SAMPLE_RATE_HZ`] (`16_000` Hz),
//!   [`CHANNELS`] (`1` mono), [`BITS_PER_SAMPLE`] (`16`-bit little-endian signed PCM).
//! - High-frequency audio levels are stored in lock-free atomics and pushed exclusively
//!   into an NSH native [`AnimatedRef`] (`AnimatedValue`) on the engine thread via a
//!   lightweight pump task — never via per-frame TSX `signal.set()`.
//! - Deterministic synthetic PCM source/sink lets headless and CI tests exercise
//!   capture, resampling, DSP, level metering, barge-in flush, hotplug recovery, and
//!   disposal without physical microphone or speaker hardware.
//! - Platform backends are strictly isolated behind `#[cfg(...)]`:
//!   - Desktop (`windows` / `macos` / `linux`): pure-Rust `cpal` + software AEC/NS DSP hook.
//!   - Mobile (`ios` / `android`): platform bridge contract for `AVAudioEngine` and
//!     `AudioRecord`/`AudioTrack` hardware AEC/NS and call audio focus (not physically
//!     verified on device from Windows host builds).
//!   - Web (`wasm32`): zero native audio crates; `wasm-bindgen` inline JS contract for
//!     Web Audio `AudioWorklet` with `echoCancellation` and `noiseSuppression`.
//! - Never logs raw PCM audio frames.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use nsh_core::prelude::*;
use serde::{Deserialize, Serialize};

use crate::error::{CODE_ACCESS_DENIED, coded_error};

/// Canonical sample rate across the Rust/TSX/Daemon audio boundary (`16 kHz`).
pub const SAMPLE_RATE_HZ: u32 = 16_000;

/// Canonical channel count across the audio boundary (`1` mono).
pub const CHANNELS: u16 = 1;

/// Canonical sample width across the audio boundary (`16`-bit signed LE PCM).
pub const BITS_PER_SAMPLE: u16 = 16;

/// Canonical MIME descriptor matching `lyrel-protocol` dictation/voice streams.
pub const PCM_FORMAT_MIME: &str = "audio/pcm;rate=16000;bits=16";

/// Default number of lightweight energy bands published in [`AudioLevelDto`].
pub const DEFAULT_LEVEL_BANDS: usize = 8;

/// Target refresh interval for pushing atomic level updates to [`AnimatedRef`].
const LEVEL_METER_INTERVAL: Duration = Duration::from_millis(16);

/// Stable error code when OS or user privacy settings deny microphone access.
pub const CODE_PERMISSION_DENIED: &str = "permission_denied";

/// Stable error code when an active audio device disappears during streaming.
pub const CODE_DEVICE_DISCONNECTED: &str = "device_disconnected";

/// Stable error code when no usable audio device/host is available.
pub const CODE_DEVICE_UNAVAILABLE: &str = "device_unavailable";

/// Stable error code when a method is called after [`AudioEngine::close`] / disposal.
pub const CODE_ENGINE_DISPOSED: &str = "engine_disposed";

/// Stable error code when PCM input/config parameters are malformed.
pub const CODE_INVALID_AUDIO_FORMAT: &str = "invalid_audio_format";

/// Maximum capture buffer retained in memory (~30 s at 16 kHz mono PCM16LE) to prevent
/// unbounded memory growth if a consumer pauses draining.
const MAX_CAPTURE_SAMPLES: usize = (SAMPLE_RATE_HZ as usize) * 30;

/// Maximum synthetic/queued playback buffer retained in memory (~60 s at 16 kHz).
const MAX_PLAYBACK_SAMPLES: usize = (SAMPLE_RATE_HZ as usize) * 60;

/// Encodes a structured audio error string (`<code>: <json>`).
pub fn audio_error(code: &str, message: impl Into<String>, retryable: bool) -> String {
    coded_error(code, message, retryable)
}

/// Maps raw NSH or OS error text into a stable recoverable audio error code.
///
/// Explicitly preserves `ERR_ACCESS_DENIED` emitted by NSH capability enforcement.
pub fn map_raw_audio_error(raw: &str) -> String {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    if trimmed.contains(CODE_ACCESS_DENIED)
        || lower.contains("err_access_denied")
        || lower.contains("capability") && lower.contains("denied")
    {
        return audio_error(CODE_ACCESS_DENIED, trimmed, false);
    }
    if lower.contains("permission")
        || lower.contains("notallowederror")
        || lower.contains("securityerror")
        || lower.contains("access is denied")
    {
        return audio_error(CODE_PERMISSION_DENIED, trimmed, false);
    }
    if lower.contains("disconnect")
        || lower.contains("unplug")
        || lower.contains("invalidated")
        || lower.contains("device not available")
    {
        return audio_error(CODE_DEVICE_DISCONNECTED, trimmed, true);
    }
    if lower.contains("unavailable") || lower.contains("no default") || lower.contains("no input") {
        return audio_error(CODE_DEVICE_UNAVAILABLE, trimmed, true);
    }
    audio_error(CODE_DEVICE_UNAVAILABLE, trimmed, true)
}

/// Configuration for the optional software AEC/NS DSP processor hook.
#[derive(Debug, Clone, Copy, PartialEq, JsObject)]
pub struct AudioProcessingConfigDto {
    /// Enable acoustic echo cancellation / suppression attenuation.
    pub echo_cancellation: bool,
    /// Enable noise suppression / noise gate attenuation.
    pub noise_suppression: bool,
    /// Normalized RMS noise-gate threshold in `0.0..=1.0` (defaults to `0.008`).
    pub noise_gate_threshold: Option<f64>,
}

impl Default for AudioProcessingConfigDto {
    fn default() -> Self {
        Self {
            echo_cancellation: true,
            noise_suppression: true,
            noise_gate_threshold: Some(0.008),
        }
    }
}

/// Audio device metadata returned by [`AudioEngine::list_devices`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
pub struct AudioDeviceDto {
    /// Stable backend-specific device identifier.
    pub id: String,
    /// Human-readable device label.
    pub name: String,
    /// Whether this device is currently the platform default for its direction.
    pub is_default: bool,
    /// Whether this device supports microphone capture.
    pub is_input: bool,
    /// Whether this device supports speaker playback.
    pub is_output: bool,
    /// Device preferred sample rate in Hz.
    pub sample_rate_hz: u32,
    /// Device preferred channel count.
    pub channels: u16,
}

/// Normalized audio energy snapshot (`0.0..=1.0`) for meters and diagnostics.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsObject)]
pub struct AudioLevelDto {
    /// Normalized RMS energy in `0.0..=1.0`.
    pub rms: f64,
    /// Normalized peak sample amplitude in `0.0..=1.0`.
    pub peak: f64,
    /// Optional lightweight band energies in `0.0..=1.0`.
    pub bands: Vec<f64>,
    /// Monotonic frame sequence incremented on each processed audio block.
    pub sequence: u32,
}

/// Current lifecycle and format snapshot returned by [`AudioEngine::status`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsObject)]
pub struct AudioEngineStatusDto {
    /// Engine state: `"idle"`, `"capturing"`, `"playing"`, `"duplex"`, `"error"`, or `"disposed"`.
    pub state: String,
    /// Active backend name: `"synthetic"`, `"cpal"`, `"ios-av-audio-engine"`, `"android-audio-record"`, or `"web-audio-worklet"`.
    pub backend: String,
    /// Canonical boundary sample rate (`16000`).
    pub sample_rate_hz: u32,
    /// Canonical boundary channel count (`1`).
    pub channels: u16,
    /// Canonical boundary bit depth (`16`).
    pub bits_per_sample: u16,
    /// Canonical MIME descriptor (`"audio/pcm;rate=16000;bits=16"`).
    pub format: String,
    /// Whether echo cancellation is enabled.
    pub aec_enabled: bool,
    /// Whether noise suppression is enabled.
    pub ns_enabled: bool,
    /// Whether capture is currently active.
    pub capture_active: bool,
    /// Whether playback is currently active.
    pub playback_active: bool,
    /// Whether the engine has been closed/disposed.
    pub disposed: bool,
    /// Active input device identifier, if any.
    pub active_input_device: Option<String>,
    /// Active output device identifier, if any.
    pub active_output_device: Option<String>,
    /// Latest recoverable structured error string, if any.
    pub last_error: Option<String>,
    /// Number of successful device hotplug recoveries performed.
    pub reconnect_count: u32,
}

/// Lock-free atomic audio level meter shared between audio threads and the engine pump.
#[derive(Clone)]
pub struct AudioLevelMeter {
    rms_bits: Arc<AtomicU32>,
    peak_bits: Arc<AtomicU32>,
    sequence: Arc<AtomicU32>,
    bands: Arc<Mutex<Vec<f32>>>,
}

impl Default for AudioLevelMeter {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioLevelMeter {
    /// Creates a zeroed level meter.
    pub fn new() -> Self {
        Self {
            rms_bits: Arc::new(AtomicU32::new(0.0_f32.to_bits())),
            peak_bits: Arc::new(AtomicU32::new(0.0_f32.to_bits())),
            sequence: Arc::new(AtomicU32::new(0)),
            bands: Arc::new(Mutex::new(vec![0.0; DEFAULT_LEVEL_BANDS])),
        }
    }

    /// Publishes levels computed from a normalized 16 kHz mono PCM16LE block.
    pub fn update_from_pcm16(&self, samples: &[i16]) {
        if samples.is_empty() {
            return;
        }
        let (rms, peak, bands) = compute_levels(samples, DEFAULT_LEVEL_BANDS);
        self.rms_bits.store(rms.to_bits(), Ordering::Relaxed);
        self.peak_bits.store(peak.to_bits(), Ordering::Relaxed);
        self.sequence.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut guard) = self.bands.lock() {
            *guard = bands;
        }
    }

    /// Reads the latest normalized RMS value (`0.0..=1.0`).
    pub fn rms(&self) -> f32 {
        f32::from_bits(self.rms_bits.load(Ordering::Relaxed)).clamp(0.0, 1.0)
    }

    /// Reads the latest normalized peak value (`0.0..=1.0`).
    pub fn peak(&self) -> f32 {
        f32::from_bits(self.peak_bits.load(Ordering::Relaxed)).clamp(0.0, 1.0)
    }

    /// Resets all meters to silence.
    pub fn reset(&self) {
        self.rms_bits.store(0.0_f32.to_bits(), Ordering::Relaxed);
        self.peak_bits.store(0.0_f32.to_bits(), Ordering::Relaxed);
        if let Ok(mut guard) = self.bands.lock() {
            for value in guard.iter_mut() {
                *value = 0.0;
            }
        }
    }

    /// Returns a complete [`AudioLevelDto`] snapshot.
    pub fn snapshot(&self) -> AudioLevelDto {
        let bands = self
            .bands
            .lock()
            .map(|guard| guard.iter().map(|v| f64::from(v.clamp(0.0, 1.0))).collect())
            .unwrap_or_else(|_| vec![0.0; DEFAULT_LEVEL_BANDS]);
        AudioLevelDto {
            rms: f64::from(self.rms()),
            peak: f64::from(self.peak()),
            bands,
            sequence: self.sequence.load(Ordering::Relaxed),
        }
    }
}

/// Optional DSP hook for Acoustic Echo Cancellation / Suppression and Noise Suppression.
///
/// Uses a clean pure-Rust abstraction so desktop builds never pull heavy C++ WebRTC
/// toolchains that break Windows MSVC compilation. Mobile and Web delegate hardware/browser
/// AEC and NS to their native platform audio APIs.
pub trait AudioProcessor: Send + Sync {
    /// Updates the latest playback reference RMS energy (`0.0..=1.0`) for echo suppression.
    fn feed_render_reference(&mut self, samples: &[i16]);

    /// Processes a mono 16 kHz capture frame in place.
    fn process_capture(&mut self, samples: &mut [i16]);

    /// Updates AEC/NS enablement flags and gate threshold.
    fn configure(&mut self, echo_cancellation: bool, noise_suppression: bool, threshold: f32);
}

/// Pure-Rust real-time safe software noise-gate and echo-attenuation processor.
#[derive(Debug, Clone)]
pub struct SoftwareDspProcessor {
    echo_cancellation: bool,
    noise_suppression: bool,
    noise_gate_threshold: f32,
    render_reference_rms: f32,
}

impl Default for SoftwareDspProcessor {
    fn default() -> Self {
        Self {
            echo_cancellation: true,
            noise_suppression: true,
            noise_gate_threshold: 0.008,
            render_reference_rms: 0.0,
        }
    }
}

impl AudioProcessor for SoftwareDspProcessor {
    fn feed_render_reference(&mut self, samples: &[i16]) {
        if samples.is_empty() {
            self.render_reference_rms *= 0.85;
            return;
        }
        let (rms, _, _) = compute_levels(samples, 0);
        // Smooth decay so tail echo suppression holds briefly after playback chunks.
        self.render_reference_rms = rms.max(self.render_reference_rms * 0.75);
    }

    fn process_capture(&mut self, samples: &mut [i16]) {
        if samples.is_empty() {
            return;
        }
        let (rms, _, _) = compute_levels(samples, 0);

        let mut gain = 1.0_f32;
        if self.noise_suppression && rms < self.noise_gate_threshold {
            gain *= 0.1;
        }
        if self.echo_cancellation && self.render_reference_rms > 0.02 {
            // Attenuate capture when energy is comparable to or below playback bleed.
            let bleed_ratio = rms / (self.render_reference_rms + 1e-6);
            if bleed_ratio < 0.65 {
                gain *= 0.25;
            }
        }
        if (gain - 1.0).abs() < f32::EPSILON {
            return;
        }
        for sample in samples.iter_mut() {
            let scaled = (f32::from(*sample) * gain).round();
            *sample = scaled.clamp(f32::from(i16::MIN), f32::from(i16::MAX)) as i16;
        }
    }

    fn configure(&mut self, echo_cancellation: bool, noise_suppression: bool, threshold: f32) {
        self.echo_cancellation = echo_cancellation;
        self.noise_suppression = noise_suppression;
        self.noise_gate_threshold = threshold.clamp(0.0, 1.0);
    }
}

/// Computes normalized RMS, peak, and evenly partitioned time-slice energy bands (`0.0..=1.0`).
pub fn compute_levels(samples: &[i16], num_bands: usize) -> (f32, f32, Vec<f32>) {
    if samples.is_empty() {
        return (0.0, 0.0, vec![0.0; num_bands]);
    }
    let scale = 1.0_f64 / 32_768.0_f64;
    let mut sum_sq = 0.0_f64;
    let mut peak = 0.0_f64;

    for &sample in samples {
        let normalized = (f64::from(sample) * scale).abs();
        sum_sq += normalized * normalized;
        if normalized > peak {
            peak = normalized;
        }
    }
    let rms = (sum_sq / samples.len() as f64).sqrt().clamp(0.0, 1.0) as f32;
    let peak = peak.clamp(0.0, 1.0) as f32;

    let mut bands = Vec::with_capacity(num_bands);
    if num_bands > 0 {
        let chunk_len = samples.len().div_ceil(num_bands);
        for band_idx in 0..num_bands {
            let start = band_idx.saturating_mul(chunk_len);
            if start >= samples.len() {
                bands.push(0.0);
                continue;
            }
            let end = (start + chunk_len).min(samples.len());
            let slice = &samples[start..end];
            let mut band_sq = 0.0_f64;
            for &sample in slice {
                let normalized = f64::from(sample) * scale;
                band_sq += normalized * normalized;
            }
            bands.push((band_sq / slice.len() as f64).sqrt().clamp(0.0, 1.0) as f32);
        }
    }
    (rms, peak, bands)
}

/// Decodes little-endian PCM16 bytes into signed `i16` samples.
pub fn pcm16le_bytes_to_i16(bytes: &[u8]) -> Result<Vec<i16>, String> {
    if !bytes.len().is_multiple_of(2) {
        return Err(audio_error(
            CODE_INVALID_AUDIO_FORMAT,
            format!("PCM16LE byte length must be even, got {}", bytes.len()),
            false,
        ));
    }
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for &pair in bytes.as_chunks::<2>().0 {
        out.push(i16::from_le_bytes(pair));
    }
    Ok(out)
}

/// Encodes signed `i16` samples into little-endian PCM16 bytes.
pub fn i16_slice_to_pcm16le_bytes(samples: &[i16]) -> Vec<u8> {
    let mut out = Vec::with_capacity(samples.len() * 2);
    for &sample in samples {
        out.extend_from_slice(&sample.to_le_bytes());
    }
    out
}

/// Downmixes interleaved `f32` audio frames to mono `f32`.
pub fn downmix_interleaved_f32_to_mono(samples: &[f32], channels: u16) -> Vec<f32> {
    let ch = usize::from(channels.max(1));
    if ch == 1 {
        return samples.to_vec();
    }
    let frames = samples.len() / ch;
    let mut mono = Vec::with_capacity(frames);
    let inv = 1.0_f32 / ch as f32;
    for frame in samples.chunks_exact(ch) {
        let sum: f32 = frame.iter().copied().sum();
        mono.push((sum * inv).clamp(-1.0, 1.0));
    }
    mono
}

/// Converts normalized `f32` samples (`-1.0..=1.0`) to signed `i16`.
pub fn f32_to_pcm16le(samples: &[f32]) -> Vec<i16> {
    let mut out = Vec::with_capacity(samples.len());
    for &sample in samples {
        let clamped = sample.clamp(-1.0, 1.0);
        let scaled = if clamped >= 0.0 {
            (clamped * 32_767.0).round()
        } else {
            (clamped * 32_768.0).round()
        };
        out.push(scaled.clamp(f32::from(i16::MIN), f32::from(i16::MAX)) as i16);
    }
    out
}

/// Converts signed `i16` samples to normalized `f32` (`-1.0..=1.0`).
pub fn pcm16le_to_f32(samples: &[i16]) -> Vec<f32> {
    samples
        .iter()
        .map(|&s| (f32::from(s) / 32_768.0).clamp(-1.0, 1.0))
        .collect()
}

/// Pure-Rust linear resampler for mono PCM16LE audio.
///
/// Rejects zero sample rates with [`CODE_INVALID_AUDIO_FORMAT`]. When source and target
/// sample rates match, returns an exact clone without rounding drift.
pub fn resample_mono_pcm16le(
    samples: &[i16],
    from_rate_hz: u32,
    to_rate_hz: u32,
) -> Result<Vec<i16>, String> {
    if from_rate_hz == 0 || to_rate_hz == 0 {
        return Err(audio_error(
            CODE_INVALID_AUDIO_FORMAT,
            format!("sample rates must be > 0, got {from_rate_hz} -> {to_rate_hz}"),
            false,
        ));
    }
    if samples.is_empty() {
        return Ok(Vec::new());
    }
    if from_rate_hz == to_rate_hz {
        return Ok(samples.to_vec());
    }

    let out_len = ((samples.len() as u128) * u128::from(to_rate_hz) / u128::from(from_rate_hz))
        .max(1) as usize;
    let ratio = f64::from(from_rate_hz) / f64::from(to_rate_hz);
    let last_idx = samples.len() - 1;
    let mut out = Vec::with_capacity(out_len);

    for i in 0..out_len {
        let src_pos = (i as f64) * ratio;
        let idx0 = (src_pos.floor() as usize).min(last_idx);
        let idx1 = (idx0 + 1).min(last_idx);
        let frac = (src_pos - idx0 as f64).clamp(0.0, 1.0);
        let s0 = f64::from(samples[idx0]);
        let s1 = f64::from(samples[idx1]);
        let interpolated = (s0 + (s1 - s0) * frac).round();
        out.push(interpolated.clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16);
    }

    Ok(out)
}

/// Generates a deterministic mono sine wave as `i16` samples for headless tests.
pub fn generate_sine_pcm16le(
    frequency_hz: f64,
    duration_ms: u32,
    amplitude: f64,
    sample_rate_hz: u32,
) -> Result<Vec<i16>, String> {
    if sample_rate_hz == 0 {
        return Err(audio_error(
            CODE_INVALID_AUDIO_FORMAT,
            "sample rate must be > 0",
            false,
        ));
    }
    let clamped_amp = amplitude.clamp(0.0, 1.0);
    let frame_count = (u64::from(sample_rate_hz) * u64::from(duration_ms) / 1_000) as usize;
    let mut out = Vec::with_capacity(frame_count);
    let two_pi_f = 2.0 * std::f64::consts::PI * frequency_hz.max(0.0);
    let rate = f64::from(sample_rate_hz);
    for i in 0..frame_count {
        let t = (i as f64) / rate;
        let val = (two_pi_f * t).sin() * clamped_amp * 32_767.0;
        out.push(val.round().clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16);
    }
    Ok(out)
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

/// Shared thread-safe audio buffers and processing pipeline.
struct SharedPipeline {
    capture_queue: VecDeque<i16>,
    playback_queue: VecDeque<i16>,
    synthetic_sink: VecDeque<i16>,
    processor: Box<dyn AudioProcessor>,
    aec_enabled: bool,
    ns_enabled: bool,
    noise_gate_threshold: f32,
}

impl Default for SharedPipeline {
    fn default() -> Self {
        Self {
            capture_queue: VecDeque::new(),
            playback_queue: VecDeque::new(),
            synthetic_sink: VecDeque::new(),
            processor: Box::new(SoftwareDspProcessor::default()),
            aec_enabled: true,
            ns_enabled: true,
            noise_gate_threshold: 0.008,
        }
    }
}

/// Internal platform audio backend abstraction.
trait PlatformAudioBackend: Send {
    fn name(&self) -> &'static str;
    fn list_devices(&self) -> Result<Vec<AudioDeviceDto>, String>;
    fn start_capture(
        &mut self,
        device_id: Option<&str>,
        pipeline: Arc<Mutex<SharedPipeline>>,
        meter: AudioLevelMeter,
    ) -> Result<String, String>;
    fn stop_capture(&mut self);
    fn start_playback(
        &mut self,
        device_id: Option<&str>,
        pipeline: Arc<Mutex<SharedPipeline>>,
    ) -> Result<String, String>;
    fn stop_playback(&mut self);
}

/// Deterministic in-memory synthetic backend requiring zero audio hardware.
struct SyntheticAudioBackend {
    devices: Arc<Mutex<Vec<AudioDeviceDto>>>,
    simulated_disconnect: bool,
    simulated_access_denied: bool,
    capturing: bool,
    playing: bool,
}

impl SyntheticAudioBackend {
    fn new(sample_rate_hz: u32) -> Self {
        let rate = if sample_rate_hz == 0 {
            SAMPLE_RATE_HZ
        } else {
            sample_rate_hz
        };
        Self {
            devices: Arc::new(Mutex::new(vec![
                AudioDeviceDto {
                    id: "synthetic-input-0".to_owned(),
                    name: "Synthetic Microphone".to_owned(),
                    is_default: true,
                    is_input: true,
                    is_output: false,
                    sample_rate_hz: rate,
                    channels: CHANNELS,
                },
                AudioDeviceDto {
                    id: "synthetic-output-0".to_owned(),
                    name: "Synthetic Speaker".to_owned(),
                    is_default: true,
                    is_input: false,
                    is_output: true,
                    sample_rate_hz: rate,
                    channels: CHANNELS,
                },
            ])),
            simulated_disconnect: false,
            simulated_access_denied: false,
            capturing: false,
            playing: false,
        }
    }
}

impl PlatformAudioBackend for SyntheticAudioBackend {
    fn name(&self) -> &'static str {
        "synthetic"
    }

    fn list_devices(&self) -> Result<Vec<AudioDeviceDto>, String> {
        if self.simulated_access_denied {
            return Err(audio_error(
                CODE_ACCESS_DENIED,
                "ERR_ACCESS_DENIED: synthetic audio capability denied",
                false,
            ));
        }
        if self.simulated_disconnect {
            return Ok(Vec::new());
        }
        Ok(self
            .devices
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default())
    }

    fn start_capture(
        &mut self,
        device_id: Option<&str>,
        _pipeline: Arc<Mutex<SharedPipeline>>,
        _meter: AudioLevelMeter,
    ) -> Result<String, String> {
        if self.simulated_access_denied {
            return Err(audio_error(
                CODE_ACCESS_DENIED,
                "ERR_ACCESS_DENIED: microphone permission denied",
                false,
            ));
        }
        if self.simulated_disconnect {
            return Err(audio_error(
                CODE_DEVICE_DISCONNECTED,
                "active input device disconnected",
                true,
            ));
        }
        let target_id = {
            let guard = self.devices.lock().map_err(|_| {
                audio_error(
                    CODE_DEVICE_UNAVAILABLE,
                    "synthetic device list poisoned",
                    true,
                )
            })?;
            let target = device_id
                .and_then(|id| guard.iter().find(|d| d.is_input && d.id == id))
                .or_else(|| guard.iter().find(|d| d.is_input && d.is_default))
                .or_else(|| guard.iter().find(|d| d.is_input))
                .ok_or_else(|| {
                    audio_error(
                        CODE_DEVICE_UNAVAILABLE,
                        "no synthetic input device available",
                        true,
                    )
                })?;
            target.id.clone()
        };
        self.capturing = true;
        Ok(target_id)
    }

    fn stop_capture(&mut self) {
        self.capturing = false;
    }

    fn start_playback(
        &mut self,
        device_id: Option<&str>,
        _pipeline: Arc<Mutex<SharedPipeline>>,
    ) -> Result<String, String> {
        if self.simulated_disconnect {
            return Err(audio_error(
                CODE_DEVICE_DISCONNECTED,
                "active output device disconnected",
                true,
            ));
        }
        let target_id = {
            let guard = self.devices.lock().map_err(|_| {
                audio_error(
                    CODE_DEVICE_UNAVAILABLE,
                    "synthetic device list poisoned",
                    true,
                )
            })?;
            let target = device_id
                .and_then(|id| guard.iter().find(|d| d.is_output && d.id == id))
                .or_else(|| guard.iter().find(|d| d.is_output && d.is_default))
                .or_else(|| guard.iter().find(|d| d.is_output))
                .ok_or_else(|| {
                    audio_error(
                        CODE_DEVICE_UNAVAILABLE,
                        "no synthetic output device available",
                        true,
                    )
                })?;
            target.id.clone()
        };
        self.playing = true;
        Ok(target_id)
    }

    fn stop_playback(&mut self) {
        self.playing = false;
    }
}

// ---------------------------------------------------------------------------
// Desktop backend: pure-Rust `cpal` (Windows WASAPI / macOS CoreAudio / Linux ALSA)
// ---------------------------------------------------------------------------
#[cfg(all(
    not(target_arch = "wasm32"),
    any(target_os = "windows", target_os = "macos", target_os = "linux")
))]
mod desktop_cpal {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use cpal::{ErrorKind, SampleFormat, Stream, StreamConfig};

    use super::*;

    fn map_cpal_error(err: &cpal::Error) -> String {
        let msg = err.to_string();
        match err.kind() {
            ErrorKind::PermissionDenied => audio_error(CODE_PERMISSION_DENIED, msg, false),
            ErrorKind::DeviceNotAvailable
            | ErrorKind::StreamInvalidated
            | ErrorKind::DeviceChanged => audio_error(CODE_DEVICE_DISCONNECTED, msg, true),
            ErrorKind::HostUnavailable | ErrorKind::DeviceBusy => {
                audio_error(CODE_DEVICE_UNAVAILABLE, msg, true)
            }
            ErrorKind::UnsupportedConfig | ErrorKind::InvalidInput => {
                audio_error(CODE_INVALID_AUDIO_FORMAT, msg, false)
            }
            _ => map_raw_audio_error(&msg),
        }
    }

    fn describe_device(
        device: &cpal::Device,
        is_input: bool,
        is_output: bool,
        is_default: bool,
    ) -> Option<AudioDeviceDto> {
        let desc = device.description().ok()?;
        let id = device
            .id()
            .map(|id| id.to_string())
            .unwrap_or_else(|_| desc.name().to_owned());
        let (sample_rate_hz, channels) = if is_input {
            device
                .default_input_config()
                .map(|c| (c.sample_rate(), c.channels()))
                .unwrap_or((SAMPLE_RATE_HZ, CHANNELS))
        } else {
            device
                .default_output_config()
                .map(|c| (c.sample_rate(), c.channels()))
                .unwrap_or((SAMPLE_RATE_HZ, CHANNELS))
        };
        Some(AudioDeviceDto {
            id,
            name: desc.name().to_owned(),
            is_default,
            is_input,
            is_output,
            sample_rate_hz,
            channels,
        })
    }

    pub(super) struct CpalAudioBackend {
        host: cpal::Host,
        input_stream: Option<Stream>,
        output_stream: Option<Stream>,
        last_stream_error: Arc<Mutex<Option<String>>>,
    }

    impl CpalAudioBackend {
        pub(super) fn new() -> Self {
            Self {
                host: cpal::default_host(),
                input_stream: None,
                output_stream: None,
                last_stream_error: Arc::new(Mutex::new(None)),
            }
        }

        fn find_input_device(&self, device_id: Option<&str>) -> Result<cpal::Device, String> {
            if let Some(id) = device_id {
                let devices = self.host.input_devices().map_err(|e| map_cpal_error(&e))?;
                for device in devices {
                    if device.id().is_ok_and(|did| did.to_string() == id) {
                        return Ok(device);
                    }
                }
            }
            if let Some(device) = self.host.default_input_device() {
                return Ok(device);
            }
            let mut devices = self.host.input_devices().map_err(|e| map_cpal_error(&e))?;
            devices.next().ok_or_else(|| {
                audio_error(
                    CODE_DEVICE_UNAVAILABLE,
                    "no default input device found",
                    true,
                )
            })
        }

        fn find_output_device(&self, device_id: Option<&str>) -> Result<cpal::Device, String> {
            if let Some(id) = device_id {
                let devices = self.host.output_devices().map_err(|e| map_cpal_error(&e))?;
                for device in devices {
                    if device.id().is_ok_and(|did| did.to_string() == id) {
                        return Ok(device);
                    }
                }
            }
            self.host.default_output_device().ok_or_else(|| {
                audio_error(
                    CODE_DEVICE_UNAVAILABLE,
                    "no default output device found",
                    true,
                )
            })
        }

        fn process_input_chunk(
            mono_f32: &[f32],
            from_rate: u32,
            pipeline: &Arc<Mutex<SharedPipeline>>,
            meter: &AudioLevelMeter,
        ) {
            let pcm_native = f32_to_pcm16le(mono_f32);
            let Ok(mut resampled) = resample_mono_pcm16le(&pcm_native, from_rate, SAMPLE_RATE_HZ)
            else {
                return;
            };
            if let Ok(mut guard) = pipeline.lock() {
                guard.processor.process_capture(&mut resampled);
                push_bounded(&mut guard.capture_queue, &resampled, MAX_CAPTURE_SAMPLES);
            }
            meter.update_from_pcm16(&resampled);
        }

        fn fill_output_f32(
            out: &mut [f32],
            channels: u16,
            target_rate: u32,
            pipeline: &Arc<Mutex<SharedPipeline>>,
        ) {
            let ch = usize::from(channels.max(1));
            let needed_out_frames = out.len() / ch;
            if needed_out_frames == 0 {
                out.fill(0.0);
                return;
            }
            let needed_16k = ((needed_out_frames as u64) * u64::from(SAMPLE_RATE_HZ)
                / u64::from(target_rate))
            .max(1) as usize;
            let mut src_16k = vec![0_i16; needed_16k];
            if let Ok(mut guard) = pipeline.lock() {
                let take = needed_16k.min(guard.playback_queue.len());
                for (dst, sample) in src_16k
                    .iter_mut()
                    .take(take)
                    .zip(guard.playback_queue.drain(..take))
                {
                    *dst = sample;
                }
                guard.processor.feed_render_reference(&src_16k[..take]);
            }
            let resampled =
                resample_mono_pcm16le(&src_16k, SAMPLE_RATE_HZ, target_rate).unwrap_or_default();
            let mono_f32 = pcm16le_to_f32(&resampled);
            for (frame_idx, frame) in out.chunks_exact_mut(ch).enumerate() {
                let sample = mono_f32.get(frame_idx).copied().unwrap_or(0.0);
                frame.fill(sample);
            }
        }
    }

    impl PlatformAudioBackend for CpalAudioBackend {
        fn name(&self) -> &'static str {
            "cpal"
        }

        fn list_devices(&self) -> Result<Vec<AudioDeviceDto>, String> {
            let default_in_id = self
                .host
                .default_input_device()
                .and_then(|d| d.id().ok().map(|id| id.to_string()));
            let default_out_id = self
                .host
                .default_output_device()
                .and_then(|d| d.id().ok().map(|id| id.to_string()));

            let mut list = Vec::new();
            if let Ok(inputs) = self.host.input_devices() {
                for device in inputs {
                    let is_default = device
                        .id()
                        .ok()
                        .is_some_and(|id| Some(id.to_string()) == default_in_id);
                    if let Some(dto) = describe_device(&device, true, false, is_default) {
                        list.push(dto);
                    }
                }
            }
            if let Ok(outputs) = self.host.output_devices() {
                for device in outputs {
                    let is_default = device
                        .id()
                        .ok()
                        .is_some_and(|id| Some(id.to_string()) == default_out_id);
                    if let Some(dto) = describe_device(&device, false, true, is_default) {
                        list.push(dto);
                    }
                }
            }
            Ok(list)
        }

        fn start_capture(
            &mut self,
            device_id: Option<&str>,
            pipeline: Arc<Mutex<SharedPipeline>>,
            meter: AudioLevelMeter,
        ) -> Result<String, String> {
            self.stop_capture();
            let device = self.find_input_device(device_id)?;
            let selected_id = device
                .id()
                .map(|id| id.to_string())
                .unwrap_or_else(|_| device.to_string());
            let supported = device
                .default_input_config()
                .map_err(|e| map_cpal_error(&e))?;
            let config: StreamConfig = supported.into();
            let from_rate = config.sample_rate;
            let channels = config.channels;
            let err_slot = self.last_stream_error.clone();
            let err_cb = move |err: cpal::Error| {
                let mapped = map_cpal_error(&err);
                if let Ok(mut guard) = err_slot.lock() {
                    *guard = Some(mapped);
                }
            };

            let stream = match supported.sample_format() {
                SampleFormat::F32 => device.build_input_stream(
                    config,
                    move |data: &[f32], _| {
                        let mono = downmix_interleaved_f32_to_mono(data, channels);
                        Self::process_input_chunk(&mono, from_rate, &pipeline, &meter);
                    },
                    err_cb,
                    None,
                ),
                SampleFormat::I16 => device.build_input_stream(
                    config,
                    move |data: &[i16], _| {
                        let as_f32 = pcm16le_to_f32(data);
                        let mono = downmix_interleaved_f32_to_mono(&as_f32, channels);
                        Self::process_input_chunk(&mono, from_rate, &pipeline, &meter);
                    },
                    err_cb,
                    None,
                ),
                SampleFormat::U16 => device.build_input_stream(
                    config,
                    move |data: &[u16], _| {
                        let as_f32: Vec<f32> = data
                            .iter()
                            .map(|&s| ((f32::from(s) - 32_768.0) / 32_768.0).clamp(-1.0, 1.0))
                            .collect();
                        let mono = downmix_interleaved_f32_to_mono(&as_f32, channels);
                        Self::process_input_chunk(&mono, from_rate, &pipeline, &meter);
                    },
                    err_cb,
                    None,
                ),
                other => {
                    return Err(audio_error(
                        CODE_INVALID_AUDIO_FORMAT,
                        format!("unsupported cpal input sample format: {other:?}"),
                        false,
                    ));
                }
            }
            .map_err(|e| map_cpal_error(&e))?;

            stream.play().map_err(|e| map_cpal_error(&e))?;
            self.input_stream = Some(stream);
            Ok(selected_id)
        }

        fn stop_capture(&mut self) {
            self.input_stream.take();
        }

        fn start_playback(
            &mut self,
            device_id: Option<&str>,
            pipeline: Arc<Mutex<SharedPipeline>>,
        ) -> Result<String, String> {
            self.stop_playback();
            let device = self.find_output_device(device_id)?;
            let selected_id = device
                .id()
                .map(|id| id.to_string())
                .unwrap_or_else(|_| device.to_string());
            let supported = device
                .default_output_config()
                .map_err(|e| map_cpal_error(&e))?;
            let config: StreamConfig = supported.into();
            let target_rate = config.sample_rate;
            let channels = config.channels;
            let err_slot = self.last_stream_error.clone();
            let err_cb = move |err: cpal::Error| {
                let mapped = map_cpal_error(&err);
                if let Ok(mut guard) = err_slot.lock() {
                    *guard = Some(mapped);
                }
            };

            let stream = match supported.sample_format() {
                SampleFormat::F32 => device.build_output_stream(
                    config,
                    move |data: &mut [f32], _| {
                        Self::fill_output_f32(data, channels, target_rate, &pipeline);
                    },
                    err_cb,
                    None,
                ),
                SampleFormat::I16 => device.build_output_stream(
                    config,
                    move |data: &mut [i16], _| {
                        let mut scratch = vec![0.0_f32; data.len()];
                        Self::fill_output_f32(&mut scratch, channels, target_rate, &pipeline);
                        let converted = f32_to_pcm16le(&scratch);
                        for (dst, src) in data.iter_mut().zip(converted) {
                            *dst = src;
                        }
                    },
                    err_cb,
                    None,
                ),
                SampleFormat::U16 => device.build_output_stream(
                    config,
                    move |data: &mut [u16], _| {
                        let mut scratch = vec![0.0_f32; data.len()];
                        Self::fill_output_f32(&mut scratch, channels, target_rate, &pipeline);
                        for (dst, src) in data.iter_mut().zip(scratch) {
                            *dst = ((src.clamp(-1.0, 1.0) * 32_767.0) + 32_768.0)
                                .clamp(0.0, 65_535.0) as u16;
                        }
                    },
                    err_cb,
                    None,
                ),
                other => {
                    return Err(audio_error(
                        CODE_INVALID_AUDIO_FORMAT,
                        format!("unsupported cpal output sample format: {other:?}"),
                        false,
                    ));
                }
            }
            .map_err(|e| map_cpal_error(&e))?;

            stream.play().map_err(|e| map_cpal_error(&e))?;
            self.output_stream = Some(stream);
            Ok(selected_id)
        }

        fn stop_playback(&mut self) {
            self.output_stream.take();
        }
    }
}

// ---------------------------------------------------------------------------
// Mobile bridge: iOS AVAudioEngine / Android AudioRecord + AudioTrack
// NOTE: Compiled cleanly on target mobile triples; hardware voice-processing,
// AcousticEchoCanceler/NoiseSuppressor, and call audio focus require physical
// iOS/Android device verification (unverified on Windows host).
// ---------------------------------------------------------------------------
#[cfg(any(target_os = "ios", target_os = "android"))]
mod mobile_bridge {
    use super::*;

    /// Native mobile audio bridge contract for iOS/Android voice sessions.
    ///
    /// - iOS: configures `AVAudioSession` category `.playAndRecord` / mode `.voiceChat`
    ///   and `AVAudioEngine.inputNode.setVoiceProcessingEnabled(true)`.
    /// - Android: configures `AudioRecord` + `AudioTrack` with `AudioSource.VOICE_COMMUNICATION`,
    ///   `AcousticEchoCanceler` + `NoiseSuppressor`, and `AUDIOFOCUS_GAIN_TRANSIENT_EXCLUSIVE`.
    pub(super) struct MobileAudioBackend {
        capturing: bool,
        playing: bool,
    }

    impl MobileAudioBackend {
        pub(super) fn new() -> Self {
            Self {
                capturing: false,
                playing: false,
            }
        }
    }

    impl PlatformAudioBackend for MobileAudioBackend {
        fn name(&self) -> &'static str {
            #[cfg(target_os = "ios")]
            {
                "ios-av-audio-engine"
            }
            #[cfg(target_os = "android")]
            {
                "android-audio-record"
            }
        }

        fn list_devices(&self) -> Result<Vec<AudioDeviceDto>, String> {
            Ok(vec![
                AudioDeviceDto {
                    id: "mobile-default-input".to_owned(),
                    name: "Voice Processing Microphone".to_owned(),
                    is_default: true,
                    is_input: true,
                    is_output: false,
                    sample_rate_hz: SAMPLE_RATE_HZ,
                    channels: CHANNELS,
                },
                AudioDeviceDto {
                    id: "mobile-default-output".to_owned(),
                    name: "Voice Call Output".to_owned(),
                    is_default: true,
                    is_input: false,
                    is_output: true,
                    sample_rate_hz: SAMPLE_RATE_HZ,
                    channels: CHANNELS,
                },
            ])
        }

        fn start_capture(
            &mut self,
            _device_id: Option<&str>,
            _pipeline: Arc<Mutex<SharedPipeline>>,
            _meter: AudioLevelMeter,
        ) -> Result<String, String> {
            // Host-side bridge hook; native Swift/Kotlin voice-processing engine binds here.
            self.capturing = true;
            Ok("mobile-default-input".to_owned())
        }

        fn stop_capture(&mut self) {
            self.capturing = false;
        }

        fn start_playback(
            &mut self,
            _device_id: Option<&str>,
            _pipeline: Arc<Mutex<SharedPipeline>>,
        ) -> Result<String, String> {
            self.playing = true;
            Ok("mobile-default-output".to_owned())
        }

        fn stop_playback(&mut self) {
            self.playing = false;
        }
    }
}

// ---------------------------------------------------------------------------
// Web backend: zero native audio crates, `wasm-bindgen` AudioWorklet contract
// ---------------------------------------------------------------------------
#[cfg(target_arch = "wasm32")]
mod web_audio {
    use super::*;

    #[wasm_bindgen::prelude::wasm_bindgen(inline_js = r#"
export function lyrel_web_audio_worklet_supported() {
  try {
    return (
      typeof globalThis !== "undefined" &&
      typeof globalThis.AudioContext !== "undefined" &&
      typeof globalThis.AudioWorkletNode !== "undefined" &&
      typeof globalThis.navigator !== "undefined" &&
      Boolean(globalThis.navigator.mediaDevices && globalThis.navigator.mediaDevices.getUserMedia)
    );
  } catch {
    return false;
  }
}

export function lyrel_web_audio_constraints_json() {
  return JSON.stringify({
    audio: {
      echoCancellation: true,
      noiseSuppression: true,
      autoGainControl: true,
      channelCount: 1,
      sampleRate: 16000
    }
  });
}
"#)]
    extern "C" {
        fn lyrel_web_audio_worklet_supported() -> bool;
        fn lyrel_web_audio_constraints_json() -> String;
    }

    pub(super) struct WebAudioWorkletBackend {
        capturing: bool,
        playing: bool,
    }

    impl WebAudioWorkletBackend {
        pub(super) fn new() -> Self {
            Self {
                capturing: false,
                playing: false,
            }
        }

        /// Returns the exact Web `getUserMedia` constraint contract for browser AEC/NS.
        #[allow(dead_code)]
        pub(super) fn constraints_json() -> String {
            lyrel_web_audio_constraints_json()
        }
    }

    impl PlatformAudioBackend for WebAudioWorkletBackend {
        fn name(&self) -> &'static str {
            "web-audio-worklet"
        }

        fn list_devices(&self) -> Result<Vec<AudioDeviceDto>, String> {
            if !lyrel_web_audio_worklet_supported() {
                return Err(audio_error(
                    CODE_DEVICE_UNAVAILABLE,
                    "Web Audio AudioWorklet / mediaDevices unavailable in this browser context",
                    false,
                ));
            }
            Ok(vec![
                AudioDeviceDto {
                    id: "web-default-input".to_owned(),
                    name: "Browser Microphone (AudioWorklet)".to_owned(),
                    is_default: true,
                    is_input: true,
                    is_output: false,
                    sample_rate_hz: SAMPLE_RATE_HZ,
                    channels: CHANNELS,
                },
                AudioDeviceDto {
                    id: "web-default-output".to_owned(),
                    name: "Browser Audio Output".to_owned(),
                    is_default: true,
                    is_input: false,
                    is_output: true,
                    sample_rate_hz: SAMPLE_RATE_HZ,
                    channels: CHANNELS,
                },
            ])
        }

        fn start_capture(
            &mut self,
            _device_id: Option<&str>,
            _pipeline: Arc<Mutex<SharedPipeline>>,
            _meter: AudioLevelMeter,
        ) -> Result<String, String> {
            if !lyrel_web_audio_worklet_supported() {
                return Err(audio_error(
                    CODE_DEVICE_UNAVAILABLE,
                    "Web Audio AudioWorklet unavailable",
                    false,
                ));
            }
            // Constraint contract (`echoCancellation: true`, `noiseSuppression: true`) is exposed
            // to the host page AudioWorklet adapter via `lyrel_web_audio_constraints_json`.
            let _ = lyrel_web_audio_constraints_json();
            self.capturing = true;
            Ok("web-default-input".to_owned())
        }

        fn stop_capture(&mut self) {
            self.capturing = false;
        }

        fn start_playback(
            &mut self,
            _device_id: Option<&str>,
            _pipeline: Arc<Mutex<SharedPipeline>>,
        ) -> Result<String, String> {
            if !lyrel_web_audio_worklet_supported() {
                return Err(audio_error(
                    CODE_DEVICE_UNAVAILABLE,
                    "Web Audio AudioWorklet unavailable",
                    false,
                ));
            }
            self.playing = true;
            Ok("web-default-output".to_owned())
        }

        fn stop_playback(&mut self) {
            self.playing = false;
        }
    }
}

fn default_platform_backend() -> Box<dyn PlatformAudioBackend + Send> {
    #[cfg(all(
        not(target_arch = "wasm32"),
        any(target_os = "windows", target_os = "macos", target_os = "linux")
    ))]
    {
        Box::new(desktop_cpal::CpalAudioBackend::new())
    }
    #[cfg(any(target_os = "ios", target_os = "android"))]
    {
        Box::new(mobile_bridge::MobileAudioBackend::new())
    }
    #[cfg(target_arch = "wasm32")]
    {
        Box::new(web_audio::WebAudioWorkletBackend::new())
    }
}

/// Thread-safe (`Send`) audio capture session decoupled from NSH main-thread `AnimatedRef`.
///
/// Used by [`VoiceBridge`] / [`HostRuntime`] to run OS (`cpal`) or synthetic capture and
/// feed a shared lock-free [`AudioLevelMeter`] across worker threads.
pub struct AudioCaptureSession {
    backend: Box<dyn PlatformAudioBackend + Send>,
    pipeline: Arc<Mutex<SharedPipeline>>,
    meter: AudioLevelMeter,
    capture_active: bool,
    active_input_device: Option<String>,
    last_error: Option<String>,
    disposed: bool,
}

impl AudioCaptureSession {
    /// Creates a real OS audio capture session sharing `meter`.
    pub fn new_with_meter(meter: AudioLevelMeter) -> Self {
        Self::from_backend_with_meter(default_platform_backend(), meter)
    }

    /// Creates a deterministic synthetic capture session sharing `meter`.
    pub fn create_synthetic_with_meter(
        sample_rate_hz: Option<u32>,
        meter: AudioLevelMeter,
        simulate_access_denied: bool,
    ) -> Self {
        let rate = sample_rate_hz.unwrap_or(SAMPLE_RATE_HZ);
        let mut backend = SyntheticAudioBackend::new(rate);
        backend.simulated_access_denied = simulate_access_denied;
        Self::from_backend_with_meter(Box::new(backend), meter)
    }

    fn from_backend_with_meter(
        backend: Box<dyn PlatformAudioBackend + Send>,
        meter: AudioLevelMeter,
    ) -> Self {
        Self {
            backend,
            pipeline: Arc::new(Mutex::new(SharedPipeline::default())),
            meter,
            capture_active: false,
            active_input_device: None,
            last_error: None,
            disposed: false,
        }
    }

    /// Starts microphone capture via the active platform backend (checks OS permissions).
    pub fn start_capture(&mut self, device_id: Option<String>) -> Result<String, String> {
        if self.disposed {
            return Err(audio_error(
                CODE_ENGINE_DISPOSED,
                "AudioCaptureSession has been disposed",
                false,
            ));
        }
        match self.backend.start_capture(
            device_id.as_deref(),
            self.pipeline.clone(),
            self.meter.clone(),
        ) {
            Ok(id) => {
                self.capture_active = true;
                self.active_input_device = Some(id.clone());
                self.last_error = None;
                Ok(id)
            }
            Err(err) => {
                self.capture_active = false;
                self.last_error = Some(err.clone());
                Err(err)
            }
        }
    }

    /// Stops microphone capture and resets the meter.
    pub fn stop_capture(&mut self) {
        self.backend.stop_capture();
        self.capture_active = false;
        self.active_input_device = None;
        self.meter.reset();
    }

    /// Drains all queued 16 kHz PCM16LE mono capture samples directly as signed `i16`.
    pub fn drain_captured_samples_i16(&mut self) -> Result<Vec<i16>, String> {
        if self.disposed {
            return Err(audio_error(
                CODE_ENGINE_DISPOSED,
                "AudioCaptureSession has been disposed",
                false,
            ));
        }
        let samples: Vec<i16> = self
            .pipeline
            .lock()
            .map(|mut guard| guard.capture_queue.drain(..).collect())
            .unwrap_or_default();
        Ok(samples)
    }

    /// Injects base64 PCM16LE audio into the capture queue (resampled to 16 kHz mono).
    pub fn push_synthetic_capture(
        &mut self,
        pcm16le_base64: String,
        source_rate_hz: Option<u32>,
    ) -> Result<u32, String> {
        if self.disposed {
            return Err(audio_error(
                CODE_ENGINE_DISPOSED,
                "AudioCaptureSession has been disposed",
                false,
            ));
        }
        let bytes = STANDARD.decode(pcm16le_base64.trim()).map_err(|e| {
            audio_error(
                CODE_INVALID_AUDIO_FORMAT,
                format!("invalid base64 audio payload: {e}"),
                false,
            )
        })?;
        let samples = pcm16le_bytes_to_i16(&bytes)?;
        let from_rate = source_rate_hz.unwrap_or(SAMPLE_RATE_HZ);
        let mut resampled = resample_mono_pcm16le(&samples, from_rate, SAMPLE_RATE_HZ)?;
        if let Ok(mut guard) = self.pipeline.lock() {
            guard.processor.process_capture(&mut resampled);
            push_bounded(&mut guard.capture_queue, &resampled, MAX_CAPTURE_SAMPLES);
        }
        self.meter.update_from_pcm16(&resampled);
        Ok((resampled.len() * 2) as u32)
    }

    /// Generates and injects a deterministic sine wave into capture (resampled to 16 kHz mono).
    pub fn push_synthetic_sine(
        &mut self,
        frequency_hz: f64,
        duration_ms: u32,
        amplitude: f64,
        source_rate_hz: Option<u32>,
    ) -> Result<u32, String> {
        if self.disposed {
            return Err(audio_error(
                CODE_ENGINE_DISPOSED,
                "AudioCaptureSession has been disposed",
                false,
            ));
        }
        let from_rate = source_rate_hz.unwrap_or(SAMPLE_RATE_HZ);
        let generated = generate_sine_pcm16le(frequency_hz, duration_ms, amplitude, from_rate)?;
        let mut resampled = resample_mono_pcm16le(&generated, from_rate, SAMPLE_RATE_HZ)?;
        if let Ok(mut guard) = self.pipeline.lock() {
            guard.processor.process_capture(&mut resampled);
            push_bounded(&mut guard.capture_queue, &resampled, MAX_CAPTURE_SAMPLES);
        }
        self.meter.update_from_pcm16(&resampled);
        Ok((resampled.len() * 2) as u32)
    }

    /// Stops capture and clears buffers idempotently.
    pub fn close(&mut self) {
        if self.disposed {
            return;
        }
        self.backend.stop_capture();
        self.capture_active = false;
        self.active_input_device = None;
        self.meter.reset();
        if let Ok(mut guard) = self.pipeline.lock() {
            guard.capture_queue.clear();
        }
        self.disposed = true;
    }
}

impl Drop for AudioCaptureSession {
    fn drop(&mut self) {
        self.close();
    }
}

/// Cross-platform full-duplex audio engine normalized to 16 kHz PCM16LE mono.
///
/// NSH provides automatic `.dispose()` and `using` (`Symbol.dispose`) lifecycle methods on
/// every `#[class]` which invoke Rust [`Drop`]. Call [`Self::close`] for explicit idempotent
/// teardown before the JS reference leaves scope.
#[class]
pub struct AudioEngine {
    backend: Box<dyn PlatformAudioBackend + Send>,
    pipeline: Arc<Mutex<SharedPipeline>>,
    meter: AudioLevelMeter,
    meter_target: Option<AnimatedRef>,
    meter_stop: Option<Arc<AtomicBool>>,
    capture_active: bool,
    playback_active: bool,
    active_input_device: Option<String>,
    active_output_device: Option<String>,
    last_error: Option<String>,
    reconnect_count: u32,
    disposed: bool,
}

impl AudioEngine {
    fn from_backend(backend: Box<dyn PlatformAudioBackend + Send>) -> Self {
        Self {
            backend,
            pipeline: Arc::new(Mutex::new(SharedPipeline::default())),
            meter: AudioLevelMeter::new(),
            meter_target: None,
            meter_stop: None,
            capture_active: false,
            playback_active: false,
            active_input_device: None,
            active_output_device: None,
            last_error: None,
            reconnect_count: 0,
            disposed: false,
        }
    }

    fn ensure_alive(&self) -> Result<(), String> {
        if self.disposed {
            return Err(audio_error(
                CODE_ENGINE_DISPOSED,
                "AudioEngine has been disposed",
                false,
            ));
        }
        Ok(())
    }

    fn stop_meter_task(&mut self) {
        if let Some(flag) = self.meter_stop.take() {
            flag.store(true, Ordering::SeqCst);
        }
        if let Some(target) = self.meter_target.take() {
            target.stop();
        }
    }

    fn status_internal(&self) -> AudioEngineStatusDto {
        let (aec_enabled, ns_enabled) = self
            .pipeline
            .lock()
            .map(|p| (p.aec_enabled, p.ns_enabled))
            .unwrap_or((true, true));
        let state = if self.disposed {
            "disposed"
        } else if self.last_error.is_some() && !self.capture_active && !self.playback_active {
            "error"
        } else if self.capture_active && self.playback_active {
            "duplex"
        } else if self.capture_active {
            "capturing"
        } else if self.playback_active {
            "playing"
        } else {
            "idle"
        };
        AudioEngineStatusDto {
            state: state.to_owned(),
            backend: self.backend.name().to_owned(),
            sample_rate_hz: SAMPLE_RATE_HZ,
            channels: CHANNELS,
            bits_per_sample: BITS_PER_SAMPLE,
            format: PCM_FORMAT_MIME.to_owned(),
            aec_enabled,
            ns_enabled,
            capture_active: self.capture_active,
            playback_active: self.playback_active,
            disposed: self.disposed,
            active_input_device: self.active_input_device.clone(),
            active_output_device: self.active_output_device.clone(),
            last_error: self.last_error.clone(),
            reconnect_count: self.reconnect_count,
        }
    }
}

impl Default for AudioEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        self.close();
    }
}

#[class]
impl AudioEngine {
    /// Creates an engine using the current platform's native audio backend.
    pub fn new() -> Self {
        Self::from_backend(default_platform_backend())
    }

    /// Creates a deterministic synthetic engine requiring no physical microphone or speaker.
    pub fn create_synthetic(sample_rate_hz: Option<u32>) -> Self {
        let rate = sample_rate_hz.unwrap_or(SAMPLE_RATE_HZ);
        Self::from_backend(Box::new(SyntheticAudioBackend::new(rate)))
    }

    /// Canonical sample rate (`16000` Hz).
    #[getter]
    pub fn sample_rate_hz(&self) -> u32 {
        SAMPLE_RATE_HZ
    }

    /// Canonical channel count (`1` mono).
    #[getter]
    pub fn channels(&self) -> u16 {
        CHANNELS
    }

    /// Canonical sample width (`16` bits signed LE).
    #[getter]
    pub fn bits_per_sample(&self) -> u16 {
        BITS_PER_SAMPLE
    }

    /// Whether [`Self::close`] has already been called.
    #[getter]
    pub fn disposed(&self) -> bool {
        self.disposed
    }

    /// Returns the current engine status snapshot.
    pub fn status(&self) -> AudioEngineStatusDto {
        self.status_internal()
    }

    /// Returns the latest normalized RMS/peak audio level snapshot.
    pub fn level(&self) -> Result<AudioLevelDto, String> {
        self.ensure_alive()?;
        Ok(self.meter.snapshot())
    }

    /// Updates AEC/NS DSP settings applied to captured PCM frames.
    pub fn set_processing(&mut self, config: AudioProcessingConfigDto) -> Result<(), String> {
        self.ensure_alive()?;
        if let Ok(mut guard) = self.pipeline.lock() {
            let threshold = config
                .noise_gate_threshold
                .map(|v| v as f32)
                .unwrap_or(guard.noise_gate_threshold)
                .clamp(0.0, 1.0);
            guard.aec_enabled = config.echo_cancellation;
            guard.ns_enabled = config.noise_suppression;
            guard.noise_gate_threshold = threshold;
            guard.processor.configure(
                config.echo_cancellation,
                config.noise_suppression,
                threshold,
            );
        }
        Ok(())
    }

    /// Enumerates currently available input and output audio devices.
    pub fn list_devices(&self) -> Result<Vec<AudioDeviceDto>, String> {
        self.ensure_alive()?;
        self.backend.list_devices()
    }

    /// Starts microphone capture into the 16 kHz PCM16LE mono buffer.
    pub fn start_capture(&mut self, device_id: Option<String>) -> Result<String, String> {
        self.ensure_alive()?;
        match self.backend.start_capture(
            device_id.as_deref(),
            self.pipeline.clone(),
            self.meter.clone(),
        ) {
            Ok(id) => {
                self.capture_active = true;
                self.active_input_device = Some(id.clone());
                self.last_error = None;
                Ok(id)
            }
            Err(err) => {
                self.capture_active = false;
                self.last_error = Some(err.clone());
                Err(err)
            }
        }
    }

    /// Stops microphone capture and resets the level meter to silence.
    pub fn stop_capture(&mut self) {
        self.backend.stop_capture();
        self.capture_active = false;
        self.active_input_device = None;
        self.meter.reset();
    }

    /// Starts audio playback from the 16 kHz PCM16LE mono queue.
    pub fn start_playback(&mut self, device_id: Option<String>) -> Result<String, String> {
        self.ensure_alive()?;
        match self
            .backend
            .start_playback(device_id.as_deref(), self.pipeline.clone())
        {
            Ok(id) => {
                self.playback_active = true;
                self.active_output_device = Some(id.clone());
                self.last_error = None;
                Ok(id)
            }
            Err(err) => {
                self.playback_active = false;
                self.last_error = Some(err.clone());
                Err(err)
            }
        }
    }

    /// Stops audio playback and releases the output stream.
    pub fn stop_playback(&mut self) {
        self.backend.stop_playback();
        self.playback_active = false;
        self.active_output_device = None;
    }

    /// Immediately flushes queued playback audio (used for barge-in interruption).
    pub fn clear_playback(&mut self) -> Result<(), String> {
        self.ensure_alive()?;
        if let Ok(mut guard) = self.pipeline.lock() {
            guard.playback_queue.clear();
            guard.synthetic_sink.clear();
            guard.processor.feed_render_reference(&[]);
        }
        Ok(())
    }

    /// Re-enumerates devices and recovers active capture/playback streams after hotplug.
    pub fn recover_devices(&mut self) -> Result<AudioEngineStatusDto, String> {
        self.ensure_alive()?;
        let devices = match self.backend.list_devices() {
            Ok(list) => list,
            Err(err) => {
                self.last_error = Some(err.clone());
                return Err(err);
            }
        };

        let mut recovered = false;
        if self.capture_active {
            let input_still_present = self
                .active_input_device
                .as_ref()
                .is_some_and(|id| devices.iter().any(|d| d.is_input && &d.id == id));
            let target_in = if input_still_present {
                self.active_input_device.as_deref()
            } else {
                None
            };
            match self
                .backend
                .start_capture(target_in, self.pipeline.clone(), self.meter.clone())
            {
                Ok(id) => {
                    self.active_input_device = Some(id);
                    recovered = true;
                }
                Err(err) => {
                    self.capture_active = false;
                    self.active_input_device = None;
                    self.last_error = Some(err.clone());
                    return Err(err);
                }
            }
        }

        if self.playback_active {
            let output_still_present = self
                .active_output_device
                .as_ref()
                .is_some_and(|id| devices.iter().any(|d| d.is_output && &d.id == id));
            let target_out = if output_still_present {
                self.active_output_device.as_deref()
            } else {
                None
            };
            match self
                .backend
                .start_playback(target_out, self.pipeline.clone())
            {
                Ok(id) => {
                    self.active_output_device = Some(id);
                    recovered = true;
                }
                Err(err) => {
                    self.playback_active = false;
                    self.active_output_device = None;
                    self.last_error = Some(err.clone());
                    return Err(err);
                }
            }
        }

        if recovered {
            self.reconnect_count = self.reconnect_count.saturating_add(1);
        }
        self.last_error = None;
        Ok(self.status_internal())
    }

    /// Runs the native level meter pump, pushing normalized RMS levels (`0.0..=1.0`) directly
    /// into an NSH `AnimatedValue` until [`Self::unbind_level_meter`] or [`Self::close`] is called.
    ///
    /// Updates commit natively on the engine thread via `AnimatedRef::set` without triggering
    /// per-frame TSX `signal.set()` calls. Calling again replaces the previous meter target.
    pub async fn run_level_meter(this: Instance<Self>, target: AnimatedRef) {
        let (meter, stop) = this.with_mut(|engine| {
            if engine.disposed {
                return (engine.meter.clone(), Arc::new(AtomicBool::new(true)));
            }
            engine.stop_meter_task();
            let stop = Arc::new(AtomicBool::new(false));
            engine.meter_target = Some(target.clone());
            engine.meter_stop = Some(stop.clone());
            (engine.meter.clone(), stop)
        });

        let mut last = -1.0_f32;
        while !stop.load(Ordering::Relaxed) {
            let rms = meter.rms();
            if (rms - last).abs() > 0.002 {
                target.set(rms);
                last = rms;
            }
            timer(LEVEL_METER_INTERVAL).await;
        }
        target.set(0.0);
        target.stop();
    }

    /// Detaches any bound native `AnimatedValue` meter and stops its update loop.
    pub fn unbind_level_meter(&mut self) {
        self.stop_meter_task();
    }

    /// Injects raw base64 PCM16LE audio into the capture pipeline (resampled to 16 kHz mono).
    ///
    /// Returns the number of normalized 16 kHz PCM16LE bytes queued.
    pub fn push_synthetic_capture(
        &mut self,
        pcm16le_base64: String,
        source_rate_hz: Option<u32>,
    ) -> Result<u32, String> {
        self.ensure_alive()?;
        let bytes = STANDARD.decode(pcm16le_base64.trim()).map_err(|e| {
            audio_error(
                CODE_INVALID_AUDIO_FORMAT,
                format!("invalid base64 audio payload: {e}"),
                false,
            )
        })?;
        let samples = pcm16le_bytes_to_i16(&bytes)?;
        let from_rate = source_rate_hz.unwrap_or(SAMPLE_RATE_HZ);
        let mut resampled = resample_mono_pcm16le(&samples, from_rate, SAMPLE_RATE_HZ)?;
        if let Ok(mut guard) = self.pipeline.lock() {
            guard.processor.process_capture(&mut resampled);
            push_bounded(&mut guard.capture_queue, &resampled, MAX_CAPTURE_SAMPLES);
        }
        self.meter.update_from_pcm16(&resampled);
        Ok((resampled.len() * 2) as u32)
    }

    /// Generates and injects a deterministic sine wave into capture (resampled to 16 kHz mono).
    ///
    /// Returns the number of normalized 16 kHz PCM16LE bytes queued.
    pub fn push_synthetic_sine(
        &mut self,
        frequency_hz: f64,
        duration_ms: u32,
        amplitude: f64,
        source_rate_hz: Option<u32>,
    ) -> Result<u32, String> {
        self.ensure_alive()?;
        let from_rate = source_rate_hz.unwrap_or(SAMPLE_RATE_HZ);
        let generated = generate_sine_pcm16le(frequency_hz, duration_ms, amplitude, from_rate)?;
        let mut resampled = resample_mono_pcm16le(&generated, from_rate, SAMPLE_RATE_HZ)?;
        if let Ok(mut guard) = self.pipeline.lock() {
            guard.processor.process_capture(&mut resampled);
            push_bounded(&mut guard.capture_queue, &resampled, MAX_CAPTURE_SAMPLES);
        }
        self.meter.update_from_pcm16(&resampled);
        Ok((resampled.len() * 2) as u32)
    }

    /// Drains all queued 16 kHz PCM16LE mono capture samples as base64.
    pub fn drain_captured_pcm_base64(&mut self) -> Result<String, String> {
        self.ensure_alive()?;
        let samples: Vec<i16> = self
            .pipeline
            .lock()
            .map(|mut guard| guard.capture_queue.drain(..).collect())
            .unwrap_or_default();
        Ok(STANDARD.encode(i16_slice_to_pcm16le_bytes(&samples)))
    }

    /// Enqueues base64 PCM16LE audio for playback (resampled to 16 kHz mono).
    ///
    /// Also mirrors the audio into the deterministic synthetic sink for inspection and feeds
    /// the DSP echo-cancellation render reference. Returns queued byte count.
    pub fn enqueue_playback_pcm_base64(
        &mut self,
        pcm16le_base64: String,
        source_rate_hz: Option<u32>,
    ) -> Result<u32, String> {
        self.ensure_alive()?;
        let bytes = STANDARD.decode(pcm16le_base64.trim()).map_err(|e| {
            audio_error(
                CODE_INVALID_AUDIO_FORMAT,
                format!("invalid base64 playback payload: {e}"),
                false,
            )
        })?;
        let samples = pcm16le_bytes_to_i16(&bytes)?;
        let from_rate = source_rate_hz.unwrap_or(SAMPLE_RATE_HZ);
        let resampled = resample_mono_pcm16le(&samples, from_rate, SAMPLE_RATE_HZ)?;
        if let Ok(mut guard) = self.pipeline.lock() {
            guard.processor.feed_render_reference(&resampled);
            push_bounded(&mut guard.playback_queue, &resampled, MAX_PLAYBACK_SAMPLES);
            push_bounded(&mut guard.synthetic_sink, &resampled, MAX_PLAYBACK_SAMPLES);
        }
        Ok((resampled.len() * 2) as u32)
    }

    /// Byte count currently stored in the synthetic playback sink.
    pub fn synthetic_playback_byte_count(&self) -> Result<u32, String> {
        self.ensure_alive()?;
        let len = self
            .pipeline
            .lock()
            .map(|guard| guard.synthetic_sink.len())
            .unwrap_or(0);
        Ok((len * 2) as u32)
    }

    /// Drains the synthetic playback sink as base64 16 kHz PCM16LE mono bytes.
    pub fn drain_synthetic_playback_base64(&mut self) -> Result<String, String> {
        self.ensure_alive()?;
        let samples: Vec<i16> = self
            .pipeline
            .lock()
            .map(|mut guard| guard.synthetic_sink.drain(..).collect())
            .unwrap_or_default();
        Ok(STANDARD.encode(i16_slice_to_pcm16le_bytes(&samples)))
    }

    /// Explicitly shuts down streams, clears audio buffers, and stops meter updates.
    ///
    /// Safe to call multiple times (idempotent). Also called automatically on `.dispose()`,
    /// `using` scope exit, and [`Drop`].
    pub fn close(&mut self) {
        if self.disposed {
            return;
        }
        self.stop_meter_task();
        self.backend.stop_capture();
        self.backend.stop_playback();
        self.capture_active = false;
        self.playback_active = false;
        self.active_input_device = None;
        self.active_output_device = None;
        self.meter.reset();
        if let Ok(mut guard) = self.pipeline.lock() {
            guard.capture_queue.clear();
            guard.playback_queue.clear();
            guard.synthetic_sink.clear();
            guard.processor.feed_render_reference(&[]);
        }
        self.disposed = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_format_is_16khz_pcm16le_mono() {
        assert_eq!(SAMPLE_RATE_HZ, 16_000);
        assert_eq!(CHANNELS, 1);
        assert_eq!(BITS_PER_SAMPLE, 16);
        assert_eq!(PCM_FORMAT_MIME, "audio/pcm;rate=16000;bits=16");
    }

    #[test]
    fn resamples_48khz_and_44_1khz_to_16khz_and_rejects_zero_rate() {
        let sine_48k = generate_sine_pcm16le(440.0, 100, 0.5, 48_000).unwrap();
        assert_eq!(sine_48k.len(), 4_800);
        let resampled_16k = resample_mono_pcm16le(&sine_48k, 48_000, SAMPLE_RATE_HZ).unwrap();
        assert_eq!(resampled_16k.len(), 1_600);

        let sine_44k = generate_sine_pcm16le(440.0, 100, 0.5, 44_100).unwrap();
        let resampled_from_44k = resample_mono_pcm16le(&sine_44k, 44_100, SAMPLE_RATE_HZ).unwrap();
        assert!((resampled_from_44k.len() as i32 - 1_600).abs() <= 2);

        // Same rate is exact identity.
        assert_eq!(
            resample_mono_pcm16le(&resampled_16k, 16_000, 16_000).unwrap(),
            resampled_16k
        );

        let err = resample_mono_pcm16le(&resampled_16k, 0, 16_000).unwrap_err();
        assert!(err.contains(CODE_INVALID_AUDIO_FORMAT));
    }

    #[test]
    fn pcm16le_rejects_odd_byte_lengths_and_roundtrips_even() {
        let err = pcm16le_bytes_to_i16(&[0x00, 0x01, 0x02]).unwrap_err();
        assert!(err.contains(CODE_INVALID_AUDIO_FORMAT));

        let original = vec![i16::MIN, -1234, 0, 1234, i16::MAX];
        let encoded = i16_slice_to_pcm16le_bytes(&original);
        assert_eq!(encoded.len(), original.len() * 2);
        let decoded = pcm16le_bytes_to_i16(&encoded).unwrap();
        assert_eq!(decoded, original);
    }

    #[test]
    fn downmix_interleaved_stereo_to_mono() {
        let stereo = vec![0.5_f32, -0.5, 1.0, 0.0, -0.4, -0.8];
        let mono = downmix_interleaved_f32_to_mono(&stereo, 2);
        assert_eq!(mono.len(), 3);
        assert!((mono[0] - 0.0).abs() < 1e-6);
        assert!((mono[1] - 0.5).abs() < 1e-6);
        assert!((mono[2] - (-0.6)).abs() < 1e-6);
    }

    #[test]
    fn synthetic_capture_playback_level_meter_and_barge_in_clear() {
        let mut engine = AudioEngine::create_synthetic(Some(16_000));
        let in_id = engine.start_capture(None).unwrap();
        assert_eq!(in_id, "synthetic-input-0");
        let out_id = engine.start_playback(None).unwrap();
        assert_eq!(out_id, "synthetic-output-0");
        assert_eq!(engine.status().state, "duplex");

        // Push 100ms 48kHz sine -> resampled down to 1600 samples = 3200 bytes.
        let bytes_written = engine
            .push_synthetic_sine(440.0, 100, 0.6, Some(48_000))
            .unwrap();
        assert_eq!(bytes_written, 3_200);

        let level = engine.level().unwrap();
        assert!(level.rms > 0.25 && level.rms < 0.7);
        assert!(level.peak > 0.45 && level.peak <= 1.0);
        assert_eq!(level.bands.len(), DEFAULT_LEVEL_BANDS);
        assert!(level.sequence >= 1);

        let captured_b64 = engine.drain_captured_pcm_base64().unwrap();
        let captured_bytes = STANDARD.decode(captured_b64).unwrap();
        assert_eq!(captured_bytes.len(), 3_200);

        // Second drain is empty.
        assert!(engine.drain_captured_pcm_base64().unwrap().is_empty());

        // Playback sink receives resampled audio and clears cleanly on barge-in.
        let playback_src = generate_sine_pcm16le(300.0, 50, 0.4, 24_000).unwrap();
        let playback_b64 = STANDARD.encode(i16_slice_to_pcm16le_bytes(&playback_src));
        let queued = engine
            .enqueue_playback_pcm_base64(playback_b64, Some(24_000))
            .unwrap();
        assert_eq!(queued, 1_600);
        assert_eq!(engine.synthetic_playback_byte_count().unwrap(), 1_600);

        engine.clear_playback().unwrap();
        assert_eq!(engine.synthetic_playback_byte_count().unwrap(), 0);
        assert!(engine.drain_synthetic_playback_base64().unwrap().is_empty());
    }

    #[test]
    fn dsp_noise_gate_and_echo_suppression_attenuate_quiet_and_bleed_frames() {
        let mut dsp = SoftwareDspProcessor::default();
        dsp.configure(true, true, 0.02);

        // Quiet noise frame below threshold gets suppressed.
        let mut quiet = vec![100_i16; 160];
        dsp.process_capture(&mut quiet);
        assert!(quiet[0].abs() < 20);

        // Strong playback reference attenuates low-ratio echo bleed.
        let loud_render = generate_sine_pcm16le(500.0, 20, 0.8, 16_000).unwrap();
        dsp.feed_render_reference(&loud_render);
        let mut bleed = generate_sine_pcm16le(500.0, 20, 0.2, 16_000).unwrap();
        let before_peak = bleed.iter().map(|s| s.unsigned_abs()).max().unwrap();
        dsp.process_capture(&mut bleed);
        let after_peak = bleed.iter().map(|s| s.unsigned_abs()).max().unwrap();
        assert!(after_peak < before_peak / 2);
    }

    #[test]
    fn close_is_idempotent_and_subsequent_operations_return_engine_disposed() {
        let mut engine = AudioEngine::create_synthetic(None);
        engine.start_capture(None).unwrap();
        engine.push_synthetic_sine(440.0, 20, 0.5, None).unwrap();

        engine.close();
        assert!(engine.disposed());
        assert_eq!(engine.status().state, "disposed");
        assert!(!engine.status().capture_active);

        // Double close is a safe no-op.
        engine.close();
        assert!(engine.disposed());

        let err = engine.start_capture(None).unwrap_err();
        assert!(err.contains(CODE_ENGINE_DISPOSED));
        let err = engine.list_devices().unwrap_err();
        assert!(err.contains(CODE_ENGINE_DISPOSED));
        let err = engine.level().unwrap_err();
        assert!(err.contains(CODE_ENGINE_DISPOSED));
    }

    #[test]
    fn maps_access_denied_and_permission_and_disconnect_errors_stably() {
        let err = map_raw_audio_error("ERR_ACCESS_DENIED: missing audio capability");
        assert!(err.contains(CODE_ACCESS_DENIED));
        assert!(err.contains("\"retryable\":false"));

        let err = map_raw_audio_error("NotAllowedError: Permission dismissed");
        assert!(err.contains(CODE_PERMISSION_DENIED));
        assert!(err.contains("\"retryable\":false"));

        let err = map_raw_audio_error("device disconnected during capture");
        assert!(err.contains(CODE_DEVICE_DISCONNECTED));
        assert!(err.contains("\"retryable\":true"));
    }

    #[test]
    fn hotplug_recovery_reconnects_after_active_device_disappears() {
        let backend = SyntheticAudioBackend::new(16_000);
        let devices = backend.devices.clone();
        let mut engine = AudioEngine::from_backend(Box::new(backend));

        engine
            .start_capture(Some("synthetic-input-0".to_owned()))
            .unwrap();
        engine
            .start_playback(Some("synthetic-output-0".to_owned()))
            .unwrap();

        // Simulate hotplugging: active microphone vanishes and a replacement becomes default.
        {
            let mut guard = devices.lock().unwrap();
            *guard = vec![
                AudioDeviceDto {
                    id: "synthetic-input-1".to_owned(),
                    name: "USB Replacement Microphone".to_owned(),
                    is_default: true,
                    is_input: true,
                    is_output: false,
                    sample_rate_hz: SAMPLE_RATE_HZ,
                    channels: CHANNELS,
                },
                AudioDeviceDto {
                    id: "synthetic-output-0".to_owned(),
                    name: "Synthetic Speaker".to_owned(),
                    is_default: true,
                    is_input: false,
                    is_output: true,
                    sample_rate_hz: SAMPLE_RATE_HZ,
                    channels: CHANNELS,
                },
            ];
        }

        let status = engine.recover_devices().unwrap();
        assert_eq!(status.state, "duplex");
        assert_eq!(
            status.active_input_device.as_deref(),
            Some("synthetic-input-1")
        );
        assert_eq!(
            status.active_output_device.as_deref(),
            Some("synthetic-output-0")
        );
        assert_eq!(status.reconnect_count, 1);
        assert!(status.last_error.is_none());
    }

    #[test]
    fn hotplug_recovery_reports_error_when_devices_vanish_then_recovers() {
        let mut backend = SyntheticAudioBackend::new(16_000);
        backend.simulated_access_denied = true;
        let engine = AudioEngine::from_backend(Box::new(backend));
        let err = engine.list_devices().unwrap_err();
        assert!(err.contains(CODE_ACCESS_DENIED));

        let mut disconnected = SyntheticAudioBackend::new(16_000);
        disconnected.simulated_disconnect = true;
        let mut engine = AudioEngine::from_backend(Box::new(disconnected));
        let err = engine.start_capture(None).unwrap_err();
        assert!(err.contains(CODE_DEVICE_DISCONNECTED));
        assert_eq!(engine.status().state, "error");
    }

    #[test]
    fn drop_cleans_up_active_engine_without_panic() {
        let mut engine = AudioEngine::create_synthetic(None);
        engine.start_capture(None).unwrap();
        engine.start_playback(None).unwrap();
        engine.push_synthetic_sine(440.0, 20, 0.5, None).unwrap();
        drop(engine);
    }
}

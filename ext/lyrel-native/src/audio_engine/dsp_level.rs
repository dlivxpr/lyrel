//! Pure-Rust DSP helpers, PCM16LE conversion, linear resampling, and lock-free level metering.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use super::{AudioLevelDto, CODE_INVALID_AUDIO_FORMAT, DEFAULT_LEVEL_BANDS, audio_error};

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

pub(super) fn push_bounded(queue: &mut VecDeque<i16>, samples: &[i16], max_len: usize) {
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

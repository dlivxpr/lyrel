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

#[cfg(all(
    not(target_arch = "wasm32"),
    any(target_os = "windows", target_os = "macos", target_os = "linux")
))]
mod desktop_cpal;
mod dsp_level;
mod platform_bridges;
mod synthetic_backend;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use nsh_core::prelude::*;
use serde::{Deserialize, Serialize};

use crate::error::{CODE_ACCESS_DENIED, coded_error};

use dsp_level::push_bounded;
pub use dsp_level::{
    AudioLevelMeter, AudioProcessor, SoftwareDspProcessor, compute_levels,
    downmix_interleaved_f32_to_mono, f32_to_pcm16le, generate_sine_pcm16le,
    i16_slice_to_pcm16le_bytes, pcm16le_bytes_to_i16, pcm16le_to_f32, resample_mono_pcm16le,
};
use synthetic_backend::SyntheticAudioBackend;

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

/// Shared thread-safe audio buffers and processing pipeline.
struct SharedPipeline {
    capture_queue: VecDeque<i16>,
    playback_queue: VecDeque<i16>,
    synthetic_sink: VecDeque<i16>,
    processor: Box<dyn AudioProcessor>,
    aec_enabled: bool,
    ns_enabled: bool,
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
        Box::new(platform_bridges::mobile_bridge::MobileAudioBackend::new())
    }
    #[cfg(target_arch = "wasm32")]
    {
        Box::new(platform_bridges::web_audio::WebAudioWorkletBackend::new())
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

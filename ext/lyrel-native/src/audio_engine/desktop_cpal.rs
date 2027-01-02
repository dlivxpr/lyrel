//! Desktop audio backend powered by pure-Rust `cpal` (Windows WASAPI / macOS CoreAudio / Linux ALSA).

#![cfg(all(
    not(target_arch = "wasm32"),
    any(target_os = "windows", target_os = "macos", target_os = "linux")
))]

use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{ErrorKind, SampleFormat, Stream, StreamConfig};

use super::dsp_level::{
    AudioLevelMeter, downmix_interleaved_f32_to_mono, f32_to_pcm16le, pcm16le_to_f32, push_bounded,
    resample_mono_pcm16le,
};
use super::{
    AudioDeviceDto, CHANNELS, CODE_DEVICE_DISCONNECTED, CODE_DEVICE_UNAVAILABLE,
    CODE_INVALID_AUDIO_FORMAT, CODE_PERMISSION_DENIED, MAX_CAPTURE_SAMPLES, PlatformAudioBackend,
    SAMPLE_RATE_HZ, SharedPipeline, audio_error, map_raw_audio_error,
};

fn map_cpal_error(err: &cpal::Error) -> String {
    let msg = err.to_string();
    match err.kind() {
        ErrorKind::PermissionDenied => audio_error(CODE_PERMISSION_DENIED, msg, false),
        ErrorKind::DeviceNotAvailable | ErrorKind::StreamInvalidated | ErrorKind::DeviceChanged => {
            audio_error(CODE_DEVICE_DISCONNECTED, msg, true)
        }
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
                        *dst = ((src.clamp(-1.0, 1.0) * 32_767.0) + 32_768.0).clamp(0.0, 65_535.0)
                            as u16;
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

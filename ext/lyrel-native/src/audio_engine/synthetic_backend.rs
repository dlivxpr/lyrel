//! Deterministic in-memory synthetic audio backend for headless and CI tests.

use std::sync::{Arc, Mutex};

use crate::error::CODE_ACCESS_DENIED;

use super::{
    AudioDeviceDto, AudioLevelMeter, CHANNELS, CODE_DEVICE_DISCONNECTED, CODE_DEVICE_UNAVAILABLE,
    PlatformAudioBackend, SAMPLE_RATE_HZ, SharedPipeline, audio_error,
};

/// Deterministic in-memory synthetic backend requiring zero audio hardware.
pub(super) struct SyntheticAudioBackend {
    #[cfg(test)]
    pub(super) devices: Arc<Mutex<Vec<AudioDeviceDto>>>,
    #[cfg(not(test))]
    devices: Arc<Mutex<Vec<AudioDeviceDto>>>,
    #[cfg(test)]
    pub(super) simulated_disconnect: bool,
    #[cfg(not(test))]
    simulated_disconnect: bool,
    pub(super) simulated_access_denied: bool,
    capturing: bool,
    playing: bool,
}

impl SyntheticAudioBackend {
    pub(super) fn new(sample_rate_hz: u32) -> Self {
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

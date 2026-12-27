//! Pure-Rust PCM16LE mono audio helpers shared across speech providers and dictation streams.
//!
//! Boundary invariant: all client/daemon audio exchange normalizes to 16 kHz PCM16LE mono.

use thiserror::Error;

/// Canonical Lyrel speech sample rate (`16 kHz`).
pub const DEFAULT_SAMPLE_RATE_HZ: u32 = 16_000;

/// Silence peak-amplitude threshold used by dictation auto-commit (`300 / 32768`).
pub const DEFAULT_SILENCE_PEAK_THRESHOLD: u16 = 300;

/// Errors returned when validating or transforming PCM16LE audio payloads.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum AudioFormatError {
    /// Input buffer is too short or truncated to contain valid headers/chunks.
    #[error("WAV payload is truncated")]
    TruncatedWav,
    /// Missing or invalid `RIFF` / `WAVE` signature.
    #[error("invalid WAV container header (expected RIFF/WAVE)")]
    InvalidWavHeader,
    /// Missing required `fmt ` or `data` chunk.
    #[error("missing required WAV chunk: {0}")]
    MissingChunk(&'static str),
    /// Malformed or unsupported `fmt ` chunk parameters.
    #[error("unsupported WAV format: {0}")]
    UnsupportedFormat(String),
    /// PCM16LE payload byte length is odd (incomplete sample).
    #[error("PCM16LE byte length must be even, got {0}")]
    OddByteLength(usize),
    /// Sample rate must be strictly positive.
    #[error("sample rate must be greater than zero")]
    InvalidSampleRate,
}

impl AudioFormatError {
    /// Stable machine-readable error code.
    pub const fn code(&self) -> &'static str {
        match self {
            Self::TruncatedWav => "truncated_wav",
            Self::InvalidWavHeader => "invalid_wav_header",
            Self::MissingChunk(_) => "missing_wav_chunk",
            Self::UnsupportedFormat(_) => "unsupported_audio_format",
            Self::OddByteLength(_) => "invalid_pcm_length",
            Self::InvalidSampleRate => "invalid_sample_rate",
        }
    }
}

/// Validated PCM16LE mono WAV contents extracted by [`parse_pcm16_mono_wav`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedWav {
    /// Sample rate in Hertz (e.g. `16000`).
    pub sample_rate: u32,
    /// Channel count (always `1`).
    pub channels: u16,
    /// Bits per sample (always `16`).
    pub bits_per_sample: u16,
    /// Raw little-endian signed 16-bit mono PCM samples (always even byte length).
    pub pcm_data: Vec<u8>,
}

/// Strictly parses a PCM16LE mono WAV byte buffer.
///
/// Rejects anything that is not `RIFF`/`WAVE`, `audioFormat = 1`, `channels = 1`,
/// `bitsPerSample = 16`, with even `data` byte length and intact chunk bounds.
pub fn parse_pcm16_mono_wav(bytes: &[u8]) -> Result<ParsedWav, AudioFormatError> {
    if bytes.len() < 12 {
        return Err(AudioFormatError::TruncatedWav);
    }
    if &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(AudioFormatError::InvalidWavHeader);
    }
    let riff_size = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
    let riff_end = riff_size
        .checked_add(8)
        .ok_or(AudioFormatError::InvalidWavHeader)?;
    if riff_end < 12 {
        return Err(AudioFormatError::InvalidWavHeader);
    }
    if riff_end > bytes.len() {
        return Err(AudioFormatError::TruncatedWav);
    }

    let mut offset = 12usize;
    let mut fmt_info: Option<(u32, u16, u16)> = None;
    let mut pcm_data: Option<Vec<u8>> = None;

    while offset < riff_end {
        if offset + 8 > riff_end {
            return Err(AudioFormatError::TruncatedWav);
        }
        let chunk_id = &bytes[offset..offset + 4];
        let chunk_size = u32::from_le_bytes([
            bytes[offset + 4],
            bytes[offset + 5],
            bytes[offset + 6],
            bytes[offset + 7],
        ]) as usize;
        let data_start = offset + 8;
        let data_end = data_start
            .checked_add(chunk_size)
            .ok_or(AudioFormatError::TruncatedWav)?;
        if data_end > riff_end {
            return Err(AudioFormatError::TruncatedWav);
        }

        if chunk_id == b"fmt " {
            if chunk_size < 16 {
                return Err(AudioFormatError::UnsupportedFormat(
                    "fmt chunk shorter than 16 bytes".to_owned(),
                ));
            }
            let audio_format = u16::from_le_bytes([bytes[data_start], bytes[data_start + 1]]);
            let channels = u16::from_le_bytes([bytes[data_start + 2], bytes[data_start + 3]]);
            let sample_rate = u32::from_le_bytes([
                bytes[data_start + 4],
                bytes[data_start + 5],
                bytes[data_start + 6],
                bytes[data_start + 7],
            ]);
            let block_align = u16::from_le_bytes([bytes[data_start + 12], bytes[data_start + 13]]);
            let bits_per_sample =
                u16::from_le_bytes([bytes[data_start + 14], bytes[data_start + 15]]);

            if audio_format != 1 {
                return Err(AudioFormatError::UnsupportedFormat(format!(
                    "audioFormat must be 1 (PCM), got {audio_format}"
                )));
            }
            if channels != 1 {
                return Err(AudioFormatError::UnsupportedFormat(format!(
                    "channels must be 1 (mono), got {channels}"
                )));
            }
            if bits_per_sample != 16 {
                return Err(AudioFormatError::UnsupportedFormat(format!(
                    "bitsPerSample must be 16, got {bits_per_sample}"
                )));
            }
            if sample_rate == 0 {
                return Err(AudioFormatError::InvalidSampleRate);
            }
            if block_align != 0 && block_align != 2 {
                return Err(AudioFormatError::UnsupportedFormat(format!(
                    "blockAlign must be 2 for mono PCM16LE, got {block_align}"
                )));
            }
            fmt_info = Some((sample_rate, channels, bits_per_sample));
        } else if chunk_id == b"data" {
            if !chunk_size.is_multiple_of(2) {
                return Err(AudioFormatError::OddByteLength(chunk_size));
            }
            pcm_data = Some(bytes[data_start..data_end].to_vec());
        }

        // RIFF chunks are padded to an even byte boundary.
        let padded_end = data_end.saturating_add(chunk_size & 1);
        if padded_end > bytes.len() && chunk_size & 1 == 1 {
            // Allow omitted trailing pad byte on the very last chunk only when at EOF.
            offset = data_end;
        } else {
            offset = padded_end;
        }
    }

    let (sample_rate, channels, bits_per_sample) =
        fmt_info.ok_or(AudioFormatError::MissingChunk("fmt "))?;
    let pcm_data = pcm_data.ok_or(AudioFormatError::MissingChunk("data"))?;

    Ok(ParsedWav {
        sample_rate,
        channels,
        bits_per_sample,
        pcm_data,
    })
}

/// Encodes raw PCM16LE mono samples into a canonical `RIFF`/`WAVE` container.
pub fn encode_pcm16_mono_wav(
    sample_rate: u32,
    pcm_data: &[u8],
) -> Result<Vec<u8>, AudioFormatError> {
    if sample_rate == 0 {
        return Err(AudioFormatError::InvalidSampleRate);
    }
    if !pcm_data.len().is_multiple_of(2) {
        return Err(AudioFormatError::OddByteLength(pcm_data.len()));
    }
    let data_len = u32::try_from(pcm_data.len())
        .map_err(|_| AudioFormatError::UnsupportedFormat("WAV data exceeds 4 GiB".to_owned()))?;
    let riff_size = 36u32
        .checked_add(data_len)
        .ok_or_else(|| AudioFormatError::UnsupportedFormat("WAV size overflow".to_owned()))?;
    let byte_rate = sample_rate
        .checked_mul(2)
        .ok_or(AudioFormatError::InvalidSampleRate)?;

    let mut out = Vec::with_capacity(44 + pcm_data.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // audioFormat = PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // channels = mono
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes()); // blockAlign
    out.extend_from_slice(&16u16.to_le_bytes()); // bitsPerSample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    out.extend_from_slice(pcm_data);
    Ok(out)
}

/// Extracts a positive sample rate from a MIME/format string such as
/// `"audio/pcm;rate=16000;bits=16"` or `"pcm; rate=24000"`.
pub fn parse_pcm_rate_from_format(format: &str) -> Option<u32> {
    for part in format.split(';') {
        let trimmed = part.trim();
        let Some((key, value)) = trimmed.split_once('=') else {
            continue;
        };
        if key.trim().eq_ignore_ascii_case("rate") {
            let rate = value.trim().parse::<u32>().ok()?;
            return (rate > 0).then_some(rate);
        }
    }
    None
}

/// Computes the maximum absolute amplitude (`0..=32768`) of a PCM16LE mono buffer.
///
/// Any trailing incomplete byte is ignored.
pub fn pcm16le_peak_abs(pcm: &[u8]) -> u16 {
    let mut peak = 0u16;
    for &[lo, hi] in pcm.as_chunks::<2>().0 {
        let sample = i16::from_le_bytes([lo, hi]);
        let abs = sample.unsigned_abs();
        if abs > peak {
            peak = abs;
        }
    }
    peak
}

/// Converts PCM16LE mono bytes into normalized `f32` samples in `[-1.0, 1.0)`.
pub fn pcm16le_to_float32(pcm: &[u8]) -> Vec<f32> {
    pcm.as_chunks::<2>()
        .0
        .iter()
        .map(|&[lo, hi]| {
            let sample = i16::from_le_bytes([lo, hi]);
            f32::from(sample) / 32768.0
        })
        .collect()
}

/// Converts normalized `f32` samples in `[-1.0, 1.0]` back into PCM16LE mono bytes.
///
/// Values outside `[-1.0, 1.0]` are saturated; `NaN` maps to `0`.
pub fn float32_to_pcm16le(samples: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(samples.len() * 2);
    for &sample in samples {
        let value = if sample.is_nan() {
            0i16
        } else {
            let scaled = (sample.clamp(-1.0, 1.0) * 32768.0).round();
            scaled.clamp(-32768.0, 32767.0) as i16
        };
        out.extend_from_slice(&value.to_le_bytes());
    }
    out
}

/// Resamples PCM16LE mono bytes from `from_rate` Hz to `to_rate` Hz using linear interpolation.
pub fn resample_pcm16le_mono(
    pcm: &[u8],
    from_rate: u32,
    to_rate: u32,
) -> Result<Vec<u8>, AudioFormatError> {
    if from_rate == 0 || to_rate == 0 {
        return Err(AudioFormatError::InvalidSampleRate);
    }
    if !pcm.len().is_multiple_of(2) {
        return Err(AudioFormatError::OddByteLength(pcm.len()));
    }
    if from_rate == to_rate || pcm.is_empty() {
        return Ok(pcm.to_vec());
    }

    let in_samples: Vec<i16> = pcm
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&[lo, hi]| i16::from_le_bytes([lo, hi]))
        .collect();
    if in_samples.len() == 1 {
        let count = ((f64::from(to_rate) / f64::from(from_rate)).round() as usize).max(1);
        let mut out = Vec::with_capacity(count * 2);
        let bytes = in_samples[0].to_le_bytes();
        for _ in 0..count {
            out.extend_from_slice(&bytes);
        }
        return Ok(out);
    }

    let out_len =
        ((in_samples.len() as f64) * f64::from(to_rate) / f64::from(from_rate)).round() as usize;
    let out_len = out_len.max(1);
    let ratio = f64::from(from_rate) / f64::from(to_rate);
    let max_idx = in_samples.len() - 1;

    let mut out = Vec::with_capacity(out_len * 2);
    for i in 0..out_len {
        let src_pos = (i as f64) * ratio;
        let idx = (src_pos.floor() as usize).min(max_idx);
        let frac = src_pos - (idx as f64);
        let s0 = f64::from(in_samples[idx]);
        let s1 = f64::from(in_samples[(idx + 1).min(max_idx)]);
        let interpolated = (s0 + (s1 - s0) * frac).round().clamp(-32768.0, 32767.0) as i16;
        out.extend_from_slice(&interpolated.to_le_bytes());
    }
    Ok(out)
}

/// Splits `data` into contiguous chunks of at most `chunk_size` bytes.
///
/// Returns an empty vector when `data` is empty or `chunk_size` is `0`.
pub fn chunk_buffer(data: &[u8], chunk_size: usize) -> Vec<Vec<u8>> {
    if data.is_empty() || chunk_size == 0 {
        return Vec::new();
    }
    data.chunks(chunk_size).map(<[u8]>::to_vec).collect()
}

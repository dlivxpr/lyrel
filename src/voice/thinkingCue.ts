import { Sound } from "nsh";
import { isAppAudioOutputMuted, subscribeOutputMute } from "./outputMute";

export interface ThinkingCueOptions {
  /** Subtle playback volume (`0.0..=1.0`, default `0.35`). */
  readonly volume?: number;
  /** Playback rate (`0.5..=2.0`, default `1.0`). */
  readonly rate?: number;
}

/**
 * Generates a subtle, soft 16-bit mono PCM WAV chime matching Paseo's thinking-state
 * audio cue without shipping a 120 KiB base64 literal in the entry bundle.
 */
export function buildThinkingCueWav(
  sampleRate = 16_000,
  durationMs = 180,
): Uint8Array {
  const sampleCount = Math.max(1, Math.floor((sampleRate * durationMs) / 1000));
  const dataSize = sampleCount * 2;
  const buffer = new ArrayBuffer(44 + dataSize);
  const view = new DataView(buffer);

  const writeAscii = (offset: number, str: string) => {
    for (let i = 0; i < str.length; i += 1) {
      view.setUint8(offset + i, str.charCodeAt(i));
    }
  };

  writeAscii(0, "RIFF");
  view.setUint32(4, 36 + dataSize, true);
  writeAscii(8, "WAVE");
  writeAscii(12, "fmt ");
  view.setUint32(16, 16, true); // PCM chunk size
  view.setUint16(20, 1, true); // PCM format
  view.setUint16(22, 1, true); // Mono
  view.setUint32(24, sampleRate, true);
  view.setUint32(28, sampleRate * 2, true);
  view.setUint16(32, 2, true);
  view.setUint16(34, 16, true);
  writeAscii(36, "data");
  view.setUint32(40, dataSize, true);

  // Two-tone gentle sine chime (523.25 Hz -> 659.25 Hz) with smooth Hanning envelope.
  for (let i = 0; i < sampleCount; i += 1) {
    const t = i / sampleRate;
    const progress = i / sampleCount;
    const env = Math.sin(Math.PI * progress);
    const freq = progress < 0.45 ? 523.25 : 659.25;
    const sample = Math.sin(2 * Math.PI * freq * t) * env * 0.22;
    const int16 = Math.max(-32768, Math.min(32767, Math.round(sample * 32767)));
    view.setInt16(44 + i * 2, int16, true);
  }

  return new Uint8Array(buffer);
}

let cachedThinkingSound: Sound | null = null;
let loadingSoundPromise: Promise<Sound | null> | null = null;

subscribeOutputMute((muted) => {
  if (muted) {
    try {
      cachedThinkingSound?.stop();
    } catch {
      // Best-effort stop when output mute engages.
    }
  }
});

/** Preloads and plays the soft Realtime Voice thinking cue when audio is supported and unmuted. */
export async function playThinkingCue(
  options: ThinkingCueOptions = {},
): Promise<boolean> {
  if (isAppAudioOutputMuted()) {
    return false;
  }
  try {
    if (!cachedThinkingSound) {
      if (!loadingSoundPromise) {
        loadingSoundPromise = (async () => {
          const available = await Sound.available();
          if (!available) return null;
          return await Sound.load(buildThinkingCueWav());
        })().catch(() => null);
      }
      cachedThinkingSound = await loadingSoundPromise;
      loadingSoundPromise = null;
    }
    if (!cachedThinkingSound) return false;
    cachedThinkingSound.play({
      volume: options.volume ?? 0.35,
      rate: options.rate ?? 1.0,
    });
    return true;
  } catch {
    return false;
  }
}

/** Disposes cached thinking-cue native sound resources. */
export function disposeThinkingCue(): void {
  try {
    cachedThinkingSound?.stop();
  } catch {
    // Best-effort stop before disposal (NSH 0.12 #8330).
  }
  try {
    cachedThinkingSound?.dispose();
  } catch {
    // Best-effort cleanup.
  }
  cachedThinkingSound = null;
  loadingSoundPromise = null;
}

import { signal, Storage } from "nsh";

export const MUTE_AUDIO_WHILE_DICTATING_KEY = "lyrel.voice.muteAudioWhileDictating";

const muteAudioWhileDictatingPrefSig = signal(true);
const outputMutedSig = signal(false);
const activeMuteTokens = new Set<string>();
const outputMuteListeners = new Set<(muted: boolean) => void>();

let prefHydrated = false;
let prefHydrationPromise: Promise<boolean> | null = null;
let prefEpoch = 0;

function notifyMuteListeners(muted: boolean): void {
  for (const listener of outputMuteListeners) {
    try {
      listener(muted);
    } catch {
      // Isolate listener errors.
    }
  }
}

/** Reads the cached `lyrel.voice.muteAudioWhileDictating` user preference (defaults to `true`). */
export function getMuteAudioWhileDictatingPref(): boolean {
  return muteAudioWhileDictatingPrefSig();
}

/** Updates and persists `lyrel.voice.muteAudioWhileDictating` immediately. */
export async function setMuteAudioWhileDictatingPref(enabled: boolean): Promise<void> {
  prefEpoch += 1;
  prefHydrated = true;
  prefHydrationPromise = null;
  muteAudioWhileDictatingPrefSig.set(enabled);
  try {
    await Storage.setItem(MUTE_AUDIO_WHILE_DICTATING_KEY, enabled ? "true" : "false");
  } catch {
    // Best-effort persistence in environments without storage.
  }
}

/** Hydrates `lyrel.voice.muteAudioWhileDictating` from `Storage` once. */
export async function hydrateMuteAudioWhileDictatingPref(): Promise<boolean> {
  if (prefHydrated) return muteAudioWhileDictatingPrefSig();
  if (!prefHydrationPromise) {
    const epoch = prefEpoch;
    prefHydrationPromise = Storage.getItem(MUTE_AUDIO_WHILE_DICTATING_KEY)
      .then((raw) => {
        if (epoch !== prefEpoch) {
          return muteAudioWhileDictatingPrefSig();
        }
        prefHydrated = true;
        if (raw === "false") {
          muteAudioWhileDictatingPrefSig.set(false);
        } else if (raw === "true") {
          muteAudioWhileDictatingPrefSig.set(true);
        }
        return muteAudioWhileDictatingPrefSig();
      })
      .catch(() => {
        if (epoch === prefEpoch) {
          prefHydrated = true;
        }
        return muteAudioWhileDictatingPrefSig();
      })
      .finally(() => {
        if (epoch === prefEpoch) {
          prefHydrationPromise = null;
        }
      });
  }
  return prefHydrationPromise;
}

/** Returns whether app audio output is currently muted by an active dictation hold. */
export function isAppAudioOutputMuted(): boolean {
  return outputMutedSig();
}

/** Subscribes to changes in app audio output mute state. */
export function subscribeOutputMute(listener: (muted: boolean) => void): () => void {
  outputMuteListeners.add(listener);
  return () => {
    outputMuteListeners.delete(listener);
  };
}

/**
 * Acquires a reference-counted app audio output mute hold for `token`.
 * Returns an idempotent release function restoring output once all holds release.
 */
export function acquireOutputMute(token: string): () => void {
  const wasMuted = activeMuteTokens.size > 0;
  activeMuteTokens.add(token);
  if (!wasMuted) {
    outputMutedSig.set(true);
    notifyMuteListeners(true);
  }
  let released = false;
  return () => {
    if (released) return;
    released = true;
    releaseOutputMute(token);
  };
}

/** Releases a specific output-mute hold token and restores audio when no holds remain. */
export function releaseOutputMute(token: string): void {
  if (!activeMuteTokens.delete(token)) return;
  if (activeMuteTokens.size === 0 && outputMutedSig()) {
    outputMutedSig.set(false);
    notifyMuteListeners(false);
  }
}

/** Clears all active output-mute holds and resets preference cache (for isolated tests). */
export function resetOutputMuteForTest(): void {
  activeMuteTokens.clear();
  if (outputMutedSig()) {
    outputMutedSig.set(false);
    notifyMuteListeners(false);
  }
  prefEpoch += 1;
  prefHydrated = false;
  prefHydrationPromise = null;
  muteAudioWhileDictatingPrefSig.set(true);
}

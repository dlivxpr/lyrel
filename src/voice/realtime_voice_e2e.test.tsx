import { expect, open, test } from "nsh/test";
import type { App } from "nsh/test";
import type { VoiceSpeechEventDto } from "lyrel-native";
import {
  buildThinkingCueWav,
  playThinkingCue,
} from "./thinkingCue";
import {
  createVoiceSessionStore,
  formatElapsedMmSs,
  type VoiceHostAdapter,
  type VoiceTimelineSyncEntry,
} from "./voiceSessionStore";
import { VOICE_FIXTURE_MODE_KEY } from "./RealtimeVoiceTestFixture";

function textOf(app: App, selector: string): string {
  return app.texts(selector).join("");
}

async function waitFixtureReady(app: App): Promise<void> {
  await app.waitUntil(() => textOf(app, "id:fixture-mode").includes("ready=true"));
}

test("formatElapsedMmSs renders MM:SS deterministically", () => {
  expect(formatElapsedMmSs(0)).toBe("00:00");
  expect(formatElapsedMmSs(-500)).toBe("00:00");
  expect(formatElapsedMmSs(9_900)).toBe("00:09");
  expect(formatElapsedMmSs(65_400)).toBe("01:05");
});

test("voiceSessionStore handles malformed events, barge-in, timeline sync, and disconnect safely", async () => {
  const listeners = new Set<(event: VoiceSpeechEventDto) => void>();
  const emit = (event: VoiceSpeechEventDto) => {
    for (const cb of listeners) cb(event);
  };
  let suspendCalls: string[] = [];
  const synced: VoiceTimelineSyncEntry[] = [];
  let keepAwake = false;

  const adapter: VoiceHostAdapter = {
    voiceCapabilities: () => ({ dictation: true, voice: true }),
    setVoiceMode: async (enabled, agentId) => {
      keepAwake = enabled;
      return { enabled, agentId: agentId ?? "a1" };
    },
    sendVoicePcmBase64: async () => {},
    setVoiceMuted: () => {},
    abortVoiceTurn: async () => {},
    ackAudioPlayed: async () => {},
    suspendVoiceSession: async (reason) => {
      keepAwake = false;
      suspendCalls.push(reason ?? "none");
    },
    voiceSessionState: () => ({
      active: keepAwake,
      state: keepAwake ? "listening" : "idle",
      agentId: "a1",
      muted: false,
      useSynthetic: true,
      queuedPlaybackBytes: 0,
      pendingPlaybackIds: [],
      keepAwakeActive: keepAwake,
      levelRms: 0,
    }),
    runVoiceLevelMeter: async () => {},
    unbindVoiceLevelMeter: () => {},
    onVoiceSpeechEvent: (cb) => {
      listeners.add(cb);
      return () => {
        listeners.delete(cb);
      };
    },
  };

  const store = createVoiceSessionStore({
    onTimelineSync: (entry) => synced.push(entry),
  });
  store.attachHost("h1", adapter, "a1");
  expect(await store.startSession()).toBe(true);
  expect(store.state()).toBe("listening");
  expect(store.keepAwakeActive()).toBe(true);

  // Malformed JSON must be ignored without crashing.
  emit({ kind: "voice_input_state", hostId: "h1", payloadJson: "{broken" });
  expect(store.state()).toBe("listening");

  // Inbound VAD interruption triggers immediate barge-in state.
  emit({
    kind: "voice_input_state",
    hostId: "h1",
    payloadJson: JSON.stringify({ state: "interrupted", agentId: "a1" }),
  });
  expect(store.state()).toBe("interrupted");
  expect(store.bargeInCount()).toBe(1);
  expect(store.lastBargeInReason()).toBe("vad");

  // Transcription and assistant chunks sync to Timeline callback.
  emit({
    kind: "transcription_result",
    hostId: "h1",
    payloadJson: JSON.stringify({ text: "Check build status", agentId: "a1" }),
  });
  emit({
    kind: "assistant_chunk",
    hostId: "h1",
    payloadJson: JSON.stringify({ text: "Build is green.", agentId: "a1" }),
  });
  expect(synced.length).toBe(2);
  expect(synced[0].kind).toBe("user");
  expect(synced[1].kind).toBe("assistant");

  // Host disconnect suspends active session and releases KeepAwake.
  await store.handleHostDisconnect();
  expect(store.state()).toBe("suspended");
  expect(store.keepAwakeActive()).toBe(false);
  expect(store.errorCode()).toBe("disconnected");
  expect(suspendCalls).toEqual(["host_disconnected"]);
});

test("desktop windows: floating/docked toggle, state transitions, barge-in, mute, timeline sync, and focus restoration", async () => {
  const app = await open("./RealtimeVoiceTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    reducedMotion: false,
  });

  await waitFixtureReady(app);
  await app.press("id:fixture-open-voice-btn");
  await app.waitFor("id:realtime-voice-floating-host");
  await app.waitFor("Listening");
  expect(textOf(app, "id:fixture-keep-awake")).toBe("keepAwake=true");
  expect(textOf(app, "id:fixture-meter-bound")).toBe("meterBound=true");
  await app.waitFor("id:voice-level-bars");

  // Drive native AnimatedValue level update without crashing or toggling reduced view.
  await app.press("id:fixture-pulse-level-btn");
  expect(app.shows("id:voice-level-bars")).toBe(true);

  // Toggle floating <-> docked mode.
  await app.press("id:voice-dock-toggle-btn");
  await app.waitFor("id:realtime-voice-docked-host");
  expect(app.shows("id:realtime-voice-floating-host")).toBe(false);
  await app.press("id:voice-dock-toggle-btn");
  await app.waitFor("id:realtime-voice-floating-host");

  // Transitions: listening -> thinking -> speaking.
  await app.press("id:fixture-emit-thinking-btn");
  await app.waitFor("Thinking");
  await app.press("id:fixture-emit-speaking-btn");
  await app.waitFor("Speaking");

  // Manual Barge-in button interrupts turn and shows badge + banner.
  await app.press("id:voice-interrupt-btn");
  await app.waitFor("Interrupted (1)");
  await app.waitFor("Assistant response interrupted.");
  expect(textOf(app, "id:fixture-abort-count")).toBe("abortCount=1");

  // Inbound VAD Barge-in increments count and updates reason banner.
  await app.press("id:fixture-emit-interrupted-btn");
  await app.waitFor("Interrupted (2)");
  await app.waitFor("Speech detected — interrupted assistant playback.");

  // Mute toggle updates adapter and badge.
  await app.press("id:voice-mute-btn");
  await app.waitFor("id:voice-muted-badge");
  expect(textOf(app, "id:fixture-muted-state")).toBe("muted=true");
  await app.press("id:voice-mute-btn");
  await app.waitUntil(() => !app.shows("id:voice-muted-badge"));
  expect(textOf(app, "id:fixture-muted-state")).toBe("muted=false");

  // Bidirectional Timeline sync excerpts + jump action.
  await app.press("id:fixture-emit-transcript-btn");
  await app.waitFor("Summarize the failing unit test");
  await app.press("id:fixture-emit-assistant-btn");
  await app.waitFor("One assertion failed in voiceSessionStore.");
  expect(textOf(app, "id:fixture-sync-count")).toBe("syncCount=2");
  await app.press("id:voice-open-timeline-btn");
  expect(textOf(app, "id:fixture-timeline-jump")).toBe("timelineJump=host-1:agent-voice-1");

  // Close panel suspends session, releases KeepAwake & level meter, and restores focus.
  await app.press("id:voice-panel-close-btn");
  await app.waitUntil(() => !app.shows("id:realtime-voice-floating-host"));
  expect(textOf(app, "id:fixture-keep-awake")).toBe("keepAwake=false");
  expect(textOf(app, "id:fixture-suspend-reason")).toBe("suspendReason=panel_closed");
  expect(textOf(app, "id:fixture-meter-bound")).toBe("meterBound=false");
  expect(textOf(app, "id:fixture-focus-restored")).toBe("focusRestored=1");

  // Reopen & dismiss via Escape keyboard shortcut through overlay stack.
  await app.press("id:fixture-open-voice-btn");
  await app.waitFor("id:realtime-voice-floating-host");
  await app.keyboard.press("escape");
  await app.waitUntil(() => !app.shows("id:realtime-voice-floating-host"));
  expect(textOf(app, "id:fixture-focus-restored")).toBe("focusRestored=2");
});

test("desktop disconnect suspends active session and releases KeepAwake", async () => {
  const app = await open("./RealtimeVoiceTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
  });

  await waitFixtureReady(app);
  await app.press("id:fixture-open-voice-btn");
  await app.waitFor("Listening");
  expect(textOf(app, "id:fixture-keep-awake")).toBe("keepAwake=true");

  await app.press("id:fixture-sim-disconnect-btn");
  await app.waitFor("id:voice-suspended-card");
  await app.waitFor("Disconnected from Daemon — microphone and keep-awake were released.");
  expect(textOf(app, "id:fixture-keep-awake")).toBe("keepAwake=false");
  expect(textOf(app, "id:fixture-suspend-reason")).toBe("suspendReason=host_disconnected");
});

test("mobile ios: global Sheet stack, >= 44pt touch targets, background suspend, and close focus restoration", async () => {
  const app = await open("./RealtimeVoiceTestFixture.tsx", {
    platform: "ios",
    width: 390,
    height: 844,
    reducedMotion: false,
  });

  await waitFixtureReady(app);
  await app.press("id:fixture-open-voice-btn");
  await app.waitFor("id:mobile-sheet-content-realtime-voice");
  await app.waitFor("Listening");
  expect(app.shows("id:realtime-voice-floating-host")).toBe(false);

  // Verify minimum iOS touch target >= 44x44pt on primary sheet controls.
  const muteBounds = app.layout("id:voice-mute-btn");
  const interruptBounds = app.layout("id:voice-interrupt-btn");
  const endBounds = app.layout("id:voice-end-btn");
  expect(muteBounds).not.toBeNull();
  expect(interruptBounds).not.toBeNull();
  expect(endBounds).not.toBeNull();
  expect((muteBounds?.height ?? 0) >= 44).toBe(true);
  expect((interruptBounds?.height ?? 0) >= 44).toBe(true);
  expect((endBounds?.height ?? 0) >= 44).toBe(true);

  // Background lifecycle suspends session and releases KeepAwake.
  await app.setLifecycle("background");
  await app.waitFor("id:voice-suspended-card");
  expect(textOf(app, "id:fixture-keep-awake")).toBe("keepAwake=false");
  expect(textOf(app, "id:fixture-suspend-reason")).toBe("suspendReason=app_background");

  // Close sheet removes it from global Sheet stack and restores focus.
  await app.press("id:voice-panel-close-btn");
  await app.waitUntil(() => !app.shows("id:mobile-sheet-content-realtime-voice"));
  expect(textOf(app, "id:fixture-focus-restored")).toBe("focusRestored=1");
});

test("mobile android: global Sheet stack >= 48dp touch targets", async () => {
  const app = await open("./RealtimeVoiceTestFixture.tsx", {
    platform: "android",
    width: 412,
    height: 915,
  });

  await waitFixtureReady(app);
  await app.press("id:fixture-open-voice-btn");
  await app.waitFor("id:mobile-sheet-content-realtime-voice");
  await app.waitFor("Listening");

  const muteBounds = app.layout("id:voice-mute-btn");
  const endBounds = app.layout("id:voice-end-btn");
  expect((muteBounds?.height ?? 0) >= 48).toBe(true);
  expect((endBounds?.height ?? 0) >= 48).toBe(true);
});

test("desktop background lifecycle suspends active session and releases KeepAwake", async () => {
  const app = await open("./RealtimeVoiceTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
  });

  await waitFixtureReady(app);
  await app.press("id:fixture-open-voice-btn");
  await app.waitFor("Listening");
  expect(textOf(app, "id:fixture-keep-awake")).toBe("keepAwake=true");

  await app.setLifecycle("background");
  await app.waitFor("id:voice-suspended-card");
  await app.waitFor("App moved to background — microphone, audio focus, and keep-awake were released.");
  expect(textOf(app, "id:fixture-keep-awake")).toBe("keepAwake=false");
  expect(textOf(app, "id:fixture-suspend-reason")).toBe("suspendReason=app_background");
});

test("guided voice_mode_disabled card navigates directly to Speech settings", async () => {
  const app = await open("./RealtimeVoiceTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: {
      [VOICE_FIXTURE_MODE_KEY]: "voice_mode_disabled",
    },
  });

  await waitFixtureReady(app);
  await app.press("id:fixture-open-voice-btn");
  await app.waitFor("id:voice-guided-disabled-card");
  await app.waitFor("Voice mode is disabled");
  expect(textOf(app, "id:fixture-keep-awake")).toBe("keepAwake=false");

  await app.press("id:voice-open-settings-btn");
  expect(textOf(app, "id:fixture-settings-jumps")).toBe("settingsJumps=1");
});

test("guided missing_local_models card navigates directly to Speech settings", async () => {
  const app = await open("./RealtimeVoiceTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: {
      [VOICE_FIXTURE_MODE_KEY]: "missing_local_models",
    },
  });

  await waitFixtureReady(app);
  await app.press("id:fixture-open-voice-btn");
  await app.waitFor("id:voice-guided-missing-models-card");
  await app.waitFor("Local speech models required");
  expect(textOf(app, "id:fixture-keep-awake")).toBe("keepAwake=false");

  await app.press("id:voice-open-settings-btn");
  expect(textOf(app, "id:fixture-settings-jumps")).toBe("settingsJumps=1");
});

test("reduced motion degrades VoiceLevelBars to static semantic dot and tabular-nums timer", async () => {
  const app = await open("./RealtimeVoiceTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    reducedMotion: true,
  });

  await waitFixtureReady(app);
  await app.press("id:fixture-open-voice-btn");
  await app.waitFor("id:voice-level-reduced-indicator");
  expect(app.shows("id:voice-level-bars")).toBe(false);
  expect(app.shows("id:voice-level-static-dot")).toBe(true);
  expect(textOf(app, "id:voice-elapsed-timer")).toBe("00:00");
  // Level meter pump must NOT bind under Reduced Motion.
  expect(textOf(app, "id:fixture-meter-bound")).toBe("meterBound=false");
});

test("voiceSessionStore disposes owned adapters and restores scoped callbacks", async () => {
  let disposeCount = 0;
  const makeOwnedAdapter = (): VoiceHostAdapter => ({
    voiceCapabilities: () => ({ dictation: true, voice: true }),
    setVoiceMode: async (enabled, agentId) => ({ enabled, agentId: agentId ?? "a1" }),
    sendVoicePcmBase64: async () => {},
    setVoiceMuted: () => {},
    abortVoiceTurn: async () => {},
    ackAudioPlayed: async () => {},
    suspendVoiceSession: async () => {},
    voiceSessionState: () => ({
      active: false,
      state: "idle",
      agentId: "a1",
      muted: false,
      useSynthetic: true,
      queuedPlaybackBytes: 0,
      pendingPlaybackIds: [],
      keepAwakeActive: false,
      levelRms: 0,
    }),
    runVoiceLevelMeter: async () => {},
    unbindVoiceLevelMeter: () => {},
    onVoiceSpeechEvent: () => () => {},
    dispose: () => {
      disposeCount += 1;
    },
  });

  const store = createVoiceSessionStore();
  let calls: string[] = [];
  const disposeCb1 = store.setCallbacks({
    onOpenSpeechSettings: () => calls.push("shell1"),
  });
  store.openSpeechSettings();
  const disposeCb2 = store.setCallbacks({
    onOpenSpeechSettings: () => calls.push("shell2"),
  });
  store.openSpeechSettings();
  // Disposing shell1 after shell2 took over must NOT clobber shell2.
  disposeCb1();
  store.openSpeechSettings();
  // Disposing shell2 restores shell1? No — shell1 registered before shell2, so disposeCb2
  // restores previous reference cleanly without leaving stale closures after full teardown.
  disposeCb2();
  expect(calls).toEqual(["shell1", "shell2", "shell2"]);

  // Owned adapter disposed on openPanel replacement and closePanel.
  const a1 = makeOwnedAdapter();
  const a2 = makeOwnedAdapter();
  await store.openPanel({ hostId: "h1", agentId: "a1", adapter: a1, autoStart: false });
  expect(disposeCount).toBe(0);
  await store.openPanel({ hostId: "h2", agentId: "a2", adapter: a2, autoStart: false });
  expect(disposeCount).toBe(1);
  await store.closePanel("panel_closed");
  expect(disposeCount).toBe(2);
});

test("buildThinkingCueWav synthesizes valid RIFF/WAVE header and playThinkingCue resolves safely", async () => {
  const wav = buildThinkingCueWav(16_000, 100);
  expect(wav.byteLength).toBeGreaterThan(44);
  expect(String.fromCharCode(wav[0], wav[1], wav[2], wav[3])).toBe("RIFF");
  expect(String.fromCharCode(wav[8], wav[9], wav[10], wav[11])).toBe("WAVE");
  const played = await playThinkingCue();
  expect(typeof played).toBe("boolean");
});

test("Desktop inline RealtimeVoiceOverlay renders 3-bar VoiceLevelBars, mute circle, and red stop circle", async () => {
  const app = await open("./RealtimeVoiceTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    reducedMotion: false,
  });

  await waitFixtureReady(app);
  await app.press("id:fixture-open-voice-btn");
  await app.waitFor("id:fixture-realtime-voice-overlay");
  await app.waitFor("id:voice-overlay-mute-btn");
  await app.waitFor("id:voice-overlay-stop-btn");

  await app.press("id:voice-overlay-mute-btn");
  await app.waitUntil(() => textOf(app, "id:fixture-muted-state") === "muted=true");

  await app.press("id:voice-overlay-stop-btn");
  await app.waitUntil(() => !app.shows("id:fixture-realtime-voice-overlay"));
});

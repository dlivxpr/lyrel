import { expect, test } from "nsh/test";
import {
  buildTranscriptionPrompt,
  createDictationController,
  formatElapsedMs,
  isPermissionDeniedError,
  parseDictationSpeechEvent,
  type DictationAdapter,
  type DictationEmptyReason,
  type DictationStreamEvent,
} from "./dictationStore";
import {
  acquireOutputMute,
  isAppAudioOutputMuted,
  resetOutputMuteForTest,
  setMuteAudioWhileDictatingPref,
} from "./outputMute";

interface Deferred<T> {
  promise: Promise<T>;
  resolve: (value: T) => void;
  reject: (err: unknown) => void;
}

function createDeferred<T>(): Deferred<T> {
  let resolve!: (value: T) => void;
  let reject!: (err: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function createMockAdapter(options?: {
  startDeferred?: () => Deferred<{ dictationId: string }>;
  appSettingsAvailable?: boolean;
  finishResult?: { empty?: boolean; reason?: DictationEmptyReason };
}) {
  const listeners = new Set<(event: DictationStreamEvent) => void>();
  const started: Array<{ dictationId?: string; transcriptionPrompt: string | null }> = [];
  const finished: string[] = [];
  const cancelled: string[] = [];
  const outputMutes: boolean[] = [];
  let settingsOpened = 0;
  let levelMeterRuns = 0;
  let levelMeterUnbinds = 0;
  let seq = 0;

  const adapter: DictationAdapter = {
    async start(input) {
      started.push({
        dictationId: input.dictationId,
        transcriptionPrompt: input.transcriptionPrompt,
      });
      if (options?.startDeferred) {
        return options.startDeferred().promise;
      }
      seq += 1;
      return { dictationId: input.dictationId ?? `dict-${seq}` };
    },
    async finish(dictationId) {
      finished.push(dictationId);
      return options?.finishResult;
    },
    async cancel(dictationId) {
      cancelled.push(dictationId);
    },
    setOutputMuted(muted) {
      outputMutes.push(muted);
    },
    subscribe(listener) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    runLevelMeter() {
      levelMeterRuns += 1;
    },
    unbindLevelMeter() {
      levelMeterUnbinds += 1;
    },
    async checkAppSettingsAvailable() {
      return options?.appSettingsAvailable ?? false;
    },
    async openAppSettings() {
      settingsOpened += 1;
      return true;
    },
  };

  const emit = (event: DictationStreamEvent) => {
    for (const listener of listeners) {
      listener(event);
    }
  };

  return {
    adapter,
    started,
    finished,
    cancelled,
    outputMutes,
    emit,
    getSettingsOpened: () => settingsOpened,
    getLevelMeterRuns: () => levelMeterRuns,
    getLevelMeterUnbinds: () => levelMeterUnbinds,
  };
}

test("buildTranscriptionPrompt composes workspace, deduplicated files, and domain terms", () => {
  expect(buildTranscriptionPrompt(undefined)).toBeNull();
  expect(buildTranscriptionPrompt({})).toBeNull();
  const prompt = buildTranscriptionPrompt({
    workspaceLabel: "lyrel-ade",
    workspacePath: "C:/repo/lyrel",
    files: ["src/voice/DictationControl.tsx", "src/voice/DictationControl.tsx", "src/composer/RichComposer.tsx"],
    terms: ["Agent session", "Composer", "Composer"],
  });
  expect(prompt).toContain("Workspace: lyrel-ade");
  expect(prompt).toContain("C:/repo/lyrel");
  expect(prompt).toContain("src/voice/DictationControl.tsx");
  expect(prompt).toContain("src/composer/RichComposer.tsx");
  expect(prompt).toContain("Agent session");
  expect(prompt).toContain("Composer");
});

test("formatElapsedMs formats mm:ss with zero padding", () => {
  expect(formatElapsedMs(0)).toBe("00:00");
  expect(formatElapsedMs(9_500)).toBe("00:09");
  expect(formatElapsedMs(65_000)).toBe("01:05");
  expect(formatElapsedMs(-100)).toBe("00:00");
});

test("isPermissionDeniedError detects ERR_ACCESS_DENIED and platform permission errors", () => {
  expect(isPermissionDeniedError(new Error("ERR_ACCESS_DENIED: microphone"))).toBe(true);
  expect(isPermissionDeniedError({ code: "microphone_permission_denied", message: "denied" })).toBe(true);
  expect(isPermissionDeniedError("NotAllowedError: Permission denied")).toBe(true);
  expect(isPermissionDeniedError(new Error("worker_crashed: process exited"))).toBe(false);
});

test("parseDictationSpeechEvent parses daemon dictation events safely", () => {
  expect(
    parseDictationSpeechEvent({
      kind: "dictation_stream_ack",
      hostId: "h1",
      payloadJson: JSON.stringify({ dictationId: "d1", ackSeq: 3 }),
    }),
  ).toEqual({ kind: "ack", dictationId: "d1", ackSeq: 3 });

  expect(
    parseDictationSpeechEvent({
      kind: "dictation_stream_finish_accepted",
      hostId: "h1",
      payloadJson: JSON.stringify({ dictationId: "d1", timeoutMs: 12000 }),
    }),
  ).toEqual({ kind: "finish_accepted", dictationId: "d1", timeoutMs: 12000 });

  expect(
    parseDictationSpeechEvent({
      kind: "dictation_stream_partial",
      hostId: "h1",
      payloadJson: JSON.stringify({ dictationId: "d1", text: "hello" }),
    }),
  ).toEqual({ kind: "partial", dictationId: "d1", text: "hello" });

  expect(
    parseDictationSpeechEvent({
      kind: "dictation_stream_final",
      hostId: "h1",
      payloadJson: JSON.stringify({ dictationId: "d1", text: "hello world" }),
    }),
  ).toEqual({ kind: "final", dictationId: "d1", text: "hello world" });

  expect(
    parseDictationSpeechEvent({
      kind: "dictation_stream_error",
      hostId: "h1",
      payloadJson: JSON.stringify({
        dictationId: "d1",
        code: "speech_worker_error",
        message: "worker crashed",
        retryable: true,
        committedText: "saved segment",
      }),
    }),
  ).toEqual({
    kind: "error",
    dictationId: "d1",
    code: "speech_worker_error",
    message: "worker crashed",
    retryable: true,
    committedText: "saved segment",
  });

  expect(
    parseDictationSpeechEvent({
      kind: "voice_input_state",
      hostId: "h1",
      payloadJson: JSON.stringify({ state: "listening" }),
    }),
  ).toBeNull();
});

test("state machine: idle -> requesting_permission -> recording -> finalizing -> idle with final injection", async () => {
  const startGate = createDeferred<{ dictationId: string }>();
  const mock = createMockAdapter({ startDeferred: () => startGate });
  const finals: string[] = [];

  const ctrl = createDictationController({
    adapter: mock.adapter,
    getPromptContext: () => ({ workspaceLabel: "lyrel", files: ["App.tsx"] }),
    onFinalText: (text) => finals.push(text),
  });

  expect(ctrl.phase()).toBe("idle");
  const startPromise = ctrl.start();
  expect(ctrl.phase()).toBe("requesting_permission");

  startGate.resolve({ dictationId: "d-flow" });
  await startPromise;
  expect(ctrl.phase()).toBe("recording");
  expect(mock.started[0]?.transcriptionPrompt).toContain("Workspace: lyrel");
  expect(mock.started[0]?.transcriptionPrompt).toContain("App.tsx");

  mock.emit({ kind: "ack", dictationId: "d-flow", ackSeq: 1 });
  expect(ctrl.ackSeq()).toBe(1);

  mock.emit({ kind: "partial", dictationId: "d-flow", text: "implement voice" });
  expect(ctrl.partialText()).toBe("implement voice");

  await ctrl.finish();
  expect(ctrl.phase()).toBe("finalizing");
  expect(mock.finished).toEqual(["d-flow"]);

  mock.emit({ kind: "finish_accepted", dictationId: "d-flow", timeoutMs: 11500 });
  expect(ctrl.finishTimeoutMs()).toBe(11500);

  mock.emit({ kind: "final", dictationId: "d-flow", text: "implement voice control" });
  expect(ctrl.phase()).toBe("idle");
  expect(ctrl.partialText()).toBe("");
  expect(finals).toEqual(["implement voice control"]);

  ctrl.dispose();
});

test("cancel clears uncommitted buffer and suppresses late final injection", async () => {
  const mock = createMockAdapter();
  const finals: string[] = [];
  const ctrl = createDictationController({
    adapter: mock.adapter,
    onFinalText: (text) => finals.push(text),
  });

  await ctrl.start();
  mock.emit({ kind: "partial", dictationId: "dict-1", text: "draft speech" });
  await ctrl.cancel();

  expect(ctrl.phase()).toBe("idle");
  expect(ctrl.partialText()).toBe("");
  expect(ctrl.committedSegments()).toEqual([]);
  expect(mock.cancelled).toEqual(["dict-1"]);

  // Late final must never inject after cancel.
  mock.emit({ kind: "final", dictationId: "dict-1", text: "stale final" });
  expect(finals).toEqual([]);

  ctrl.dispose();
});

test("error preserves committed segments and retry combines them with new final text", async () => {
  const mock = createMockAdapter();
  const finals: string[] = [];
  const ctrl = createDictationController({
    adapter: mock.adapter,
    onFinalText: (text) => finals.push(text),
  });

  await ctrl.start();
  mock.emit({
    kind: "error",
    dictationId: "dict-1",
    code: "speech_worker_error",
    message: "worker restarted",
    retryable: true,
    committedText: "first sentence",
  });

  expect(ctrl.phase()).toBe("error");
  expect(ctrl.committedSegments()).toEqual(["first sentence"]);
  expect(ctrl.errorInfo()?.code).toBe("speech_worker_error");
  expect(ctrl.errorInfo()?.retryable).toBe(true);

  await ctrl.retry();
  expect(ctrl.phase()).toBe("recording");
  expect(ctrl.committedSegments()).toEqual(["first sentence"]);

  mock.emit({ kind: "final", dictationId: "dict-2", text: "second sentence" });
  expect(ctrl.phase()).toBe("idle");
  expect(ctrl.committedSegments()).toEqual([]);
  expect(finals).toEqual(["first sentence second sentence"]);

  ctrl.dispose();
});

test("permission denied sets permissionDenied and checks AppSettings availability", async () => {
  const startGate = createDeferred<{ dictationId: string }>();
  const mock = createMockAdapter({
    startDeferred: () => startGate,
    appSettingsAvailable: true,
  });

  const ctrl = createDictationController({
    adapter: mock.adapter,
    onFinalText: () => {},
  });

  const p = ctrl.start();
  startGate.reject(new Error("ERR_ACCESS_DENIED: Microphone permission denied"));
  await p;
  await Promise.resolve();

  expect(ctrl.phase()).toBe("error");
  expect(ctrl.permissionDenied()).toBe(true);
  expect(ctrl.appSettingsAvailable()).toBe(true);

  const opened = await ctrl.openSettings();
  expect(opened).toBe(true);
  expect(mock.getSettingsOpened()).toBe(1);

  ctrl.dispose();
});

test("push-to-talk release during requesting_permission finishes cleanly after start resolves", async () => {
  const startGate = createDeferred<{ dictationId: string }>();
  const mock = createMockAdapter({ startDeferred: () => startGate });
  const finals: string[] = [];

  const ctrl = createDictationController({
    adapter: mock.adapter,
    initialMode: "pushToTalk",
    onFinalText: (text) => finals.push(text),
  });

  expect(ctrl.mode()).toBe("pushToTalk");
  ctrl.handlePressDown();
  expect(ctrl.phase()).toBe("requesting_permission");

  ctrl.handlePressUp();
  startGate.resolve({ dictationId: "d-ptt" });
  for (let i = 0; i < 6 && ctrl.phase() !== "finalizing"; i += 1) {
    await Promise.resolve();
  }

  expect(ctrl.phase()).toBe("finalizing");
  expect(mock.finished).toEqual(["d-ptt"]);

  mock.emit({ kind: "final", dictationId: "d-ptt", text: "quick note" });
  expect(ctrl.phase()).toBe("idle");
  expect(finals).toEqual(["quick note"]);

  ctrl.dispose();
});

test("empty transcript and empty no-audio enter explicit empty phase without stray insertion", async () => {
  resetOutputMuteForTest();
  const mockNoTranscript = createMockAdapter();
  const finals: string[] = [];
  const empties: string[] = [];
  const ctrl = createDictationController({
    adapter: mockNoTranscript.adapter,
    onFinalText: (text) => finals.push(text),
    onEmpty: (reason) => empties.push(reason),
  });

  await ctrl.start();
  expect(isAppAudioOutputMuted()).toBe(true);
  await ctrl.finish();
  expect(isAppAudioOutputMuted()).toBe(false);

  mockNoTranscript.emit({ kind: "final", dictationId: "dict-1", text: "   \n " });
  expect(ctrl.phase()).toBe("empty");
  expect(ctrl.emptyReason()).toBe("no-transcript");
  expect(finals).toEqual([]);
  expect(empties).toEqual(["no-transcript"]);

  ctrl.dismissEmpty();
  expect(ctrl.phase()).toBe("idle");
  expect(ctrl.emptyReason()).toBeNull();
  ctrl.dispose();

  // Empty no-audio reported synchronously by finish() transitions straight out of finalizing.
  const mockNoAudio = createMockAdapter({
    finishResult: { empty: true, reason: "no-audio" },
  });
  const ctrl2 = createDictationController({
    adapter: mockNoAudio.adapter,
    onFinalText: (text) => finals.push(text),
    onEmpty: (reason) => empties.push(reason),
  });
  await ctrl2.start();
  expect(isAppAudioOutputMuted()).toBe(true);
  await ctrl2.finish();
  expect(ctrl2.phase()).toBe("empty");
  expect(ctrl2.emptyReason()).toBe("no-audio");
  expect(isAppAudioOutputMuted()).toBe(false);
  expect(empties).toEqual(["no-transcript", "no-audio"]);
  ctrl2.dispose();
});

test("muteAudioWhileDictating mutes output during recording and restores on cancel/error", async () => {
  resetOutputMuteForTest();
  await setMuteAudioWhileDictatingPref(true);
  const mock = createMockAdapter();
  const ctrl = createDictationController({
    adapter: mock.adapter,
    onFinalText: () => {},
  });

  await ctrl.start();
  expect(isAppAudioOutputMuted()).toBe(true);
  expect(mock.outputMutes).toEqual([true]);

  await ctrl.cancel();
  expect(isAppAudioOutputMuted()).toBe(false);
  expect(mock.outputMutes).toEqual([true, false]);

  // Error restores mute immediately.
  await ctrl.start();
  expect(isAppAudioOutputMuted()).toBe(true);
  mock.emit({
    kind: "error",
    dictationId: "dict-2",
    code: "stt_failed",
    message: "provider error",
    retryable: true,
    committedText: null,
  });
  expect(isAppAudioOutputMuted()).toBe(false);
  ctrl.dispose();

  // When preference is disabled, recording leaves app audio unmuted.
  await setMuteAudioWhileDictatingPref(false);
  const mock2 = createMockAdapter();
  const ctrl2 = createDictationController({
    adapter: mock2.adapter,
    onFinalText: () => {},
  });
  await ctrl2.start();
  expect(isAppAudioOutputMuted()).toBe(false);
  expect(mock2.outputMutes).toEqual([]);
  ctrl2.dispose();
  resetOutputMuteForTest();
});

test("cancelled dictationId stays poisoned and late partial/final events never leak into subsequent session", async () => {
  resetOutputMuteForTest();
  const mock = createMockAdapter();
  const finals: string[] = [];
  const ctrl = createDictationController({
    adapter: mock.adapter,
    onFinalText: (text) => finals.push(text),
  });

  await ctrl.start();
  const cancelledId = ctrl.dictationId()!;
  await ctrl.cancel();

  // Start a new dictation session right away.
  await ctrl.start();
  const activeId = ctrl.dictationId()!;
  expect(activeId).not.toBe(cancelledId);

  // Late events from the cancelled ID must be discarded cleanly.
  mock.emit({ kind: "partial", dictationId: cancelledId, text: "stale partial" });
  mock.emit({ kind: "final", dictationId: cancelledId, text: "stale final" });
  expect(ctrl.phase()).toBe("recording");
  expect(ctrl.partialText()).toBe("");
  expect(finals).toEqual([]);

  await ctrl.finish();
  mock.emit({ kind: "final", dictationId: activeId, text: "fresh transcript" });
  expect(finals).toEqual(["fresh transcript"]);
  ctrl.dispose();
});

test("overlapping mute holds prevent premature adapter unmute while refcount > 0", async () => {
  resetOutputMuteForTest();
  await setMuteAudioWhileDictatingPref(true);

  const mock = createMockAdapter();
  const ctrl = createDictationController({
    adapter: mock.adapter,
    onFinalText: () => {},
  });

  // External mute hold keeps refcount > 0 across dictation finish/cancel.
  const releaseExternal = acquireOutputMute("external-hold");
  expect(isAppAudioOutputMuted()).toBe(true);

  await ctrl.start();
  expect(mock.outputMutes).toEqual([true]);

  await ctrl.cancel();
  expect(isAppAudioOutputMuted()).toBe(true);
  // Adapter must NOT receive setOutputMuted(false) while external hold is active!
  expect(mock.outputMutes).toEqual([true]);

  // Release external hold, then start+finish a second session -> unmutes cleanly when refcount hits 0.
  releaseExternal();
  expect(isAppAudioOutputMuted()).toBe(false);

  await ctrl.start();
  expect(mock.outputMutes).toEqual([true, true]);
  await ctrl.finish();
  expect(isAppAudioOutputMuted()).toBe(false);
  expect(mock.outputMutes).toEqual([true, true, false]);

  ctrl.dispose();
  resetOutputMuteForTest();
});

test("coded JSON audio errors unwrap cleanly to human-readable message", async () => {
  const startGate = createDeferred<{ dictationId: string }>();
  const mock = createMockAdapter({ startDeferred: () => startGate });
  const ctrl = createDictationController({
    adapter: mock.adapter,
    onFinalText: () => {},
  });

  const p = ctrl.start();
  startGate.reject(
    new Error(
      'device_unavailable: {"code":"device_unavailable","message":"no default input device found","retryable":true}',
    ),
  );
  await p;

  expect(ctrl.phase()).toBe("error");
  expect(ctrl.errorInfo()?.code).toBe("device_unavailable");
  expect(ctrl.errorInfo()?.message).toBe("no default input device found");
  expect(ctrl.errorInfo()?.message).not.toContain("{");

  ctrl.dispose();
});

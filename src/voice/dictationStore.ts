import { signal, type AnimatedValue } from "nsh";
import { AppSettings } from "nsh/mobile";
import type { HostApi, VoiceSpeechEventDto } from "lyrel-native";
import {
  acquireOutputMute,
  getMuteAudioWhileDictatingPref,
  hydrateMuteAudioWhileDictatingPref,
  isAppAudioOutputMuted,
} from "./outputMute";

/** Explicit dictation state machine phases rendered across Composer surfaces. */
export type DictationPhase =
  | "idle"
  | "requesting_permission"
  | "recording"
  | "finalizing"
  | "empty"
  | "error";

/** Reason dictation completed without producing insertable text. */
export type DictationEmptyReason = "no-audio" | "no-transcript";

/** User-selectable Composer dictation gesture modes. */
export type DictationMode = "toggle" | "pushToTalk";

/** Contextual hints gathered from the active Workspace to improve STT accuracy. */
export interface DictationPromptContext {
  workspaceLabel?: string;
  workspacePath?: string;
  files?: readonly string[];
  terms?: readonly string[];
}

/** Normalized dictation error state exposed to the UI. */
export interface DictationErrorInfo {
  code: string;
  message: string;
  retryable: boolean;
  permissionDenied: boolean;
}

/** Parsed dictation-domain subset of inbound `VoiceSpeechEventDto`. */
export type DictationStreamEvent =
  | { kind: "ack"; dictationId: string; ackSeq: number }
  | { kind: "finish_accepted"; dictationId: string; timeoutMs: number | null }
  | { kind: "partial"; dictationId: string; text: string }
  | { kind: "final"; dictationId: string; text: string }
  | {
      kind: "error";
      dictationId: string;
      code: string;
      message: string;
      retryable: boolean;
      committedText: string | null;
    };

/** Injectable transport/audio adapter so UI and E2E tests run without a microphone. */
export interface DictationAdapter {
  start(input: {
    dictationId?: string;
    transcriptionPrompt: string | null;
    useSynthetic?: boolean;
  }): Promise<{ dictationId: string }>;
  finish(
    dictationId: string,
  ): Promise<void | { empty?: boolean; reason?: DictationEmptyReason }>;
  cancel(dictationId: string): Promise<void>;
  subscribe(listener: (event: DictationStreamEvent) => void): () => void;
  setOutputMuted?(muted: boolean): void;
  runLevelMeter?(target: AnimatedValue): Promise<void> | void;
  unbindLevelMeter?(): void;
  checkAppSettingsAvailable?(): Promise<boolean>;
  openAppSettings?(): Promise<boolean>;
}

/** Options for [`createDictationController`]. */
export interface DictationControllerOptions {
  adapter: DictationAdapter;
  initialMode?: DictationMode;
  getPromptContext?: () => DictationPromptContext | undefined;
  shouldMuteOutput?: () => boolean;
  onFinalText?: (text: string) => void;
  onEmpty?: (reason: DictationEmptyReason) => void;
}

/** Public reactive state and actions for Composer dictation. */
export interface DictationController {
  readonly phase: () => DictationPhase;
  readonly mode: () => DictationMode;
  readonly dictationId: () => string | null;
  readonly partialText: () => string;
  readonly committedSegments: () => readonly string[];
  readonly elapsedMs: () => number;
  readonly ackSeq: () => number;
  readonly finishTimeoutMs: () => number | null;
  readonly emptyReason: () => DictationEmptyReason | null;
  readonly errorInfo: () => DictationErrorInfo | null;
  readonly permissionDenied: () => boolean;
  readonly appSettingsAvailable: () => boolean;
  readonly lastPrompt: () => string | null;
  setMode(mode: DictationMode): void;
  bindLevelMeter(target: AnimatedValue): void;
  start(): Promise<void>;
  finish(): Promise<void>;
  cancel(): Promise<void>;
  retry(): Promise<void>;
  dismissError(): void;
  dismissEmpty(): void;
  openSettings(): Promise<boolean>;
  handlePress(): void;
  handlePressDown(): void;
  handlePressUp(): void;
  dispose(): void;
}

const MAX_PROMPT_FILES = 12;
const MAX_PROMPT_TERMS = 20;
const ELAPSED_TICK_MS = 1000;

function uniqueNonEmpty(values: readonly string[] | undefined, cap: number): string[] {
  if (!values || values.length === 0) return [];
  const seen = new Set<string>();
  const out: string[] = [];
  for (const raw of values) {
    const trimmed = raw.trim();
    if (!trimmed || seen.has(trimmed)) continue;
    seen.add(trimmed);
    out.push(trimmed);
    if (out.length >= cap) break;
  }
  return out;
}

/** Builds a deterministic `transcriptionPrompt` from Workspace, files, and domain terms. */
export function buildTranscriptionPrompt(
  ctx?: DictationPromptContext,
): string | null {
  if (!ctx) return null;
  const parts: string[] = [];
  const wsLabel = ctx.workspaceLabel?.trim();
  const wsPath = ctx.workspacePath?.trim();
  if (wsLabel) {
    parts.push(`Workspace: ${wsLabel}`);
  }
  if (wsPath) {
    parts.push(`Path: ${wsPath}`);
  }
  const files = uniqueNonEmpty(ctx.files, MAX_PROMPT_FILES);
  if (files.length > 0) {
    parts.push(`Files: ${files.join(", ")}`);
  }
  const terms = uniqueNonEmpty(ctx.terms, MAX_PROMPT_TERMS);
  if (terms.length > 0) {
    parts.push(`Terms: ${terms.join(", ")}`);
  }
  return parts.length > 0 ? parts.join("\n") : null;
}

/** Formats elapsed recording duration as zero-padded `mm:ss` for `tabular-nums` display. */
export function formatElapsedMs(elapsedMs: number): string {
  const safeMs = Number.isFinite(elapsedMs) && elapsedMs > 0 ? elapsedMs : 0;
  const totalSeconds = Math.floor(safeMs / 1000);
  const minutes = Math.floor(totalSeconds / 60);
  const seconds = totalSeconds % 60;
  return `${String(minutes).padStart(2, "0")}:${String(seconds).padStart(2, "0")}`;
}

function unwrapCodedError(rawCode: string, rawMessage: string): { code: string; message: string } {
  const trimmed = rawMessage.trim();
  let code = rawCode;
  let candidateJson = trimmed;
  const prefixed = trimmed.match(/^(ERR_[A-Z_]+|[a-z0-9_]+):\s*(\{[\s\S]*\})$/i);
  if (prefixed) {
    if (!code || code === "dictation_error") {
      code = prefixed[1];
    }
    candidateJson = prefixed[2];
  }
  if (candidateJson.startsWith("{") && candidateJson.endsWith("}")) {
    try {
      const parsed = JSON.parse(candidateJson) as Record<string, unknown>;
      if (parsed && typeof parsed === "object") {
        const parsedCode =
          typeof parsed.code === "string" && parsed.code.trim() ? parsed.code.trim() : code;
        const parsedMessage =
          typeof parsed.message === "string" && parsed.message.trim()
            ? parsed.message.trim()
            : trimmed;
        return { code: parsedCode || "dictation_error", message: parsedMessage };
      }
    } catch {
      // Leave unparsed non-JSON error text intact.
    }
  }
  return { code: code || "dictation_error", message: trimmed || "dictation_error" };
}

function extractErrorParts(err: unknown): { code: string; message: string } {
  if (err && typeof err === "object") {
    const obj = err as Record<string, unknown>;
    const rawCode = typeof obj.code === "string" && obj.code.trim() ? obj.code.trim() : "";
    const rawMessage =
      typeof obj.message === "string" && obj.message.trim()
        ? obj.message.trim()
        : err instanceof Error
          ? err.message
          : String(err);
    const derivedCode =
      rawCode ||
      (rawMessage.match(/^(ERR_[A-Z_]+|[a-z_]+_error|permission_denied)/i)?.[1] ??
        "dictation_error");
    return unwrapCodedError(derivedCode, rawMessage);
  }
  const text = String(err ?? "dictation_error").trim();
  const matched = text.match(/^(ERR_[A-Z_]+|[a-z0-9_]+)(?::\s*|$)/i);
  return unwrapCodedError(matched?.[1] ?? "dictation_error", text || "dictation_error");
}

/** Returns `true` when an error reflects denied microphone/audio permission or `ERR_ACCESS_DENIED`. */
export function isPermissionDeniedError(err: unknown): boolean {
  const { code, message } = extractErrorParts(err);
  const combined = `${code} ${message}`.toLowerCase();
  return (
    combined.includes("err_access_denied") ||
    combined.includes("permission_denied") ||
    combined.includes("permission denied") ||
    combined.includes("notallowederror") ||
    combined.includes("access_denied") ||
    combined.includes("access denied")
  );
}

/** Parses inbound `VoiceSpeechEventDto` records belonging to the dictation stream lifecycle. */
export function parseDictationSpeechEvent(
  event: VoiceSpeechEventDto,
): DictationStreamEvent | null {
  let payload: Record<string, unknown> = {};
  try {
    const parsed = JSON.parse(event.payloadJson);
    if (parsed && typeof parsed === "object") {
      payload = parsed as Record<string, unknown>;
    }
  } catch {
    return null;
  }

  const dictationId =
    typeof payload.dictationId === "string" ? payload.dictationId : "";

  switch (event.kind) {
    case "dictation_stream_ack":
      if (typeof payload.ackSeq !== "number") return null;
      return { kind: "ack", dictationId, ackSeq: payload.ackSeq };
    case "dictation_stream_finish_accepted":
      return {
        kind: "finish_accepted",
        dictationId,
        timeoutMs: typeof payload.timeoutMs === "number" ? payload.timeoutMs : null,
      };
    case "dictation_stream_partial":
      return {
        kind: "partial",
        dictationId,
        text: typeof payload.text === "string" ? payload.text : "",
      };
    case "dictation_stream_final":
      return {
        kind: "final",
        dictationId,
        text: typeof payload.text === "string" ? payload.text : "",
      };
    case "dictation_stream_error": {
      const rawCode = typeof payload.code === "string" ? payload.code : "dictation_error";
      const rawMessage =
        typeof payload.message === "string" ? payload.message : "dictation_error";
      const unwrapped = unwrapCodedError(rawCode, rawMessage);
      return {
        kind: "error",
        dictationId,
        code: unwrapped.code,
        message: unwrapped.message,
        retryable: payload.retryable !== false,
        committedText:
          typeof payload.committedText === "string" && payload.committedText.trim()
            ? payload.committedText.trim()
            : null,
      };
    }
    default:
      return null;
  }
}

function appendCommittedSegment(
  existing: readonly string[],
  segment: string | null,
): string[] {
  const trimmed = segment?.trim() ?? "";
  if (!trimmed) return [...existing];
  if (existing.length > 0 && existing[existing.length - 1] === trimmed) {
    return [...existing];
  }
  return [...existing, trimmed];
}

function combineCommittedAndFinal(
  committed: readonly string[],
  finalText: string,
): string {
  const trimmedFinal = finalText.trim();
  if (committed.length === 0) return trimmedFinal;
  const prefix = committed.join(" ").trim();
  if (!trimmedFinal) return prefix;
  if (trimmedFinal.startsWith(prefix)) return trimmedFinal;
  return `${prefix} ${trimmedFinal}`;
}

/** Creates the production [`DictationAdapter`] wired to `HostApi` and mobile `AppSettings`. */
export function createHostApiDictationAdapter(
  getApi: () => HostApi | null,
  opts?: { useSynthetic?: boolean },
): DictationAdapter {
  let activeStop: (() => void) | null = null;
  const listeners = new Set<(event: DictationStreamEvent) => void>();

  const ensureSubscribed = () => {
    if (activeStop) return;
    const api = getApi();
    if (!api) return;
    activeStop = api.onVoiceSpeechEvent((dto) => {
      const parsed = parseDictationSpeechEvent(dto);
      if (!parsed) return;
      for (const listener of listeners) {
        listener(parsed);
      }
    });
  };

  return {
    async start(input) {
      const api = getApi();
      if (!api) {
        throw new Error("dictation_disconnected: Host is not connected");
      }
      ensureSubscribed();
      const state = await api.startDictation({
        dictationId: input.dictationId ?? null,
        transcriptionPrompt: input.transcriptionPrompt,
        useSynthetic: input.useSynthetic ?? opts?.useSynthetic ?? null,
      });
      return {
        dictationId: state.dictationId ?? input.dictationId ?? `dict-${Date.now()}`,
      };
    },
    async finish() {
      const api = getApi();
      if (!api) {
        throw new Error("dictation_disconnected: Host is not connected");
      }
      const state = await api.finishDictation();
      if (!state.active && state.nextSeq === 0 && state.state === "cancelled") {
        return { empty: true, reason: "no-audio" as const };
      }
    },
    async cancel() {
      const api = getApi();
      if (!api) return;
      await api.cancelDictation();
    },
    setOutputMuted(muted) {
      const api = getApi();
      if (!api) return;
      try {
        api.setAudioOutputMuted(muted);
      } catch {
        // Ignore on disconnected or legacy mock HostApi instances.
      }
    },
    subscribe(listener) {
      listeners.add(listener);
      ensureSubscribed();
      return () => {
        listeners.delete(listener);
        if (listeners.size === 0 && activeStop) {
          activeStop();
          activeStop = null;
        }
      };
    },
    runLevelMeter(target) {
      const api = getApi();
      if (!api) return;
      return api.runVoiceLevelMeter(target);
    },
    unbindLevelMeter() {
      const api = getApi();
      if (!api) return;
      api.unbindVoiceLevelMeter();
    },
    async checkAppSettingsAvailable() {
      try {
        return await AppSettings.available();
      } catch {
        return false;
      }
    },
    async openAppSettings() {
      try {
        const res = await AppSettings.open();
        return Boolean(res.opened);
      } catch {
        return false;
      }
    },
  };
}

/**
 * Creates a clean single-owner dictation state machine controller for Composer UX.
 *
 * Enforces:
 * - `idle -> requesting_permission -> recording -> finalizing -> idle | error`
 * - Dual modes: `"toggle"` and `"pushToTalk"`
 * - Native `AnimatedValue` level metering (ZERO per-frame `signal.set()`)
 * - Coarse 1 s elapsed timer strictly during `recording`
 * - Cancellation suppresses late `final` injection and clears uncommitted buffers
 * - Failure preserves committed segments across retry
 */
export function createDictationController(
  options: DictationControllerOptions,
): DictationController {
  const phase = signal<DictationPhase>("idle");
  const mode = signal<DictationMode>(options.initialMode ?? "toggle");
  const dictationId = signal<string | null>(null);
  const partialText = signal("");
  const committedSegments = signal<readonly string[]>([]);
  const elapsedMs = signal(0);
  const ackSeq = signal(-1);
  const finishTimeoutMs = signal<number | null>(null);
  const emptyReason = signal<DictationEmptyReason | null>(null);
  const errorInfo = signal<DictationErrorInfo | null>(null);
  const permissionDenied = signal(false);
  const appSettingsAvailable = signal(false);
  const lastPrompt = signal<string | null>(null);

  let disposed = false;
  let attemptSeq = 0;
  let activeAttemptId = 0;
  let pendingReleaseAfterStart = false;
  let recordingStartedAt = 0;
  let elapsedTimer: ReturnType<typeof setInterval> | null = null;
  let levelTarget: AnimatedValue | null = null;
  let levelPumpActive = false;
  let activeMuteRelease: (() => void) | null = null;
  const cancelledIds = new Set<string>();

  const markIdCancelled = (id: string | null | undefined) => {
    if (!id) return;
    cancelledIds.add(id);
    if (cancelledIds.size > 32) {
      const oldest = cancelledIds.values().next().value;
      if (oldest !== undefined) cancelledIds.delete(oldest);
    }
  };

  const releaseMuteHold = () => {
    if (activeMuteRelease) {
      const rel = activeMuteRelease;
      activeMuteRelease = null;
      rel();
      if (!isAppAudioOutputMuted()) {
        try {
          options.adapter.setOutputMuted?.(false);
        } catch {
          // Ignore unmute failures on disconnected hosts.
        }
      }
    }
  };

  const acquireMuteHold = (token: string) => {
    const shouldMute = options.shouldMuteOutput
      ? options.shouldMuteOutput()
      : getMuteAudioWhileDictatingPref();
    if (!shouldMute) return;
    releaseMuteHold();
    activeMuteRelease = acquireOutputMute(token);
    try {
      options.adapter.setOutputMuted?.(true);
    } catch {
      // Ignore adapter mute failures on disconnected/mock hosts.
    }
  };

  void hydrateMuteAudioWhileDictatingPref();

  const stopElapsedTimer = (captureFinal: boolean) => {
    if (elapsedTimer !== null) {
      clearInterval(elapsedTimer);
      elapsedTimer = null;
    }
    if (captureFinal && recordingStartedAt > 0) {
      elapsedMs.set(Math.max(0, Date.now() - recordingStartedAt));
      recordingStartedAt = 0;
    }
  };

  const startElapsedTimer = () => {
    stopElapsedTimer(false);
    recordingStartedAt = Date.now();
    elapsedMs.set(0);
    elapsedTimer = setInterval(() => {
      if (disposed || phase() !== "recording") {
        stopElapsedTimer(false);
        return;
      }
      elapsedMs.set(Math.max(0, Date.now() - recordingStartedAt));
    }, ELAPSED_TICK_MS);
  };

  const stopLevelMeter = () => {
    if (levelPumpActive) {
      levelPumpActive = false;
      try {
        options.adapter.unbindLevelMeter?.();
      } catch {
        // Ignore teardown failures on disconnected hosts.
      }
    }
    levelTarget?.set(0);
  };

  const startLevelMeter = () => {
    if (!levelTarget || !options.adapter.runLevelMeter) return;
    stopLevelMeter();
    levelPumpActive = true;
    try {
      const result = options.adapter.runLevelMeter(levelTarget);
      if (result && typeof (result as Promise<void>).catch === "function") {
        void (result as Promise<void>).catch(() => {
          levelPumpActive = false;
        });
      }
    } catch {
      levelPumpActive = false;
    }
  };

  const checkSettingsAvailabilityForAttempt = (attempt: number) => {
    if (!options.adapter.checkAppSettingsAvailable) {
      appSettingsAvailable.set(false);
      return;
    }
    void options.adapter
      .checkAppSettingsAvailable()
      .then((available) => {
        if (disposed || attempt !== activeAttemptId || !permissionDenied()) return;
        appSettingsAvailable.set(Boolean(available));
      })
      .catch(() => {
        if (disposed || attempt !== activeAttemptId) return;
        appSettingsAvailable.set(false);
      });
  };

  const enterError = (
    attempt: number,
    code: string,
    message: string,
    retryable: boolean,
    denied: boolean,
    committedText: string | null,
  ) => {
    stopElapsedTimer(false);
    stopLevelMeter();
    releaseMuteHold();
    if (committedText) {
      committedSegments.update((prev) => appendCommittedSegment(prev, committedText));
    }
    emptyReason.set(null);
    errorInfo.set({ code, message, retryable, permissionDenied: denied });
    permissionDenied.set(denied);
    appSettingsAvailable.set(false);
    phase.set("error");
    if (denied) {
      checkSettingsAvailabilityForAttempt(attempt);
    }
  };

  const unsubscribe = options.adapter.subscribe((event) => {
    if (disposed) return;
    if (event.dictationId && cancelledIds.has(event.dictationId)) {
      return;
    }
    const currentId = dictationId();
    const currentPhase = phase();
    if (!currentId || (event.dictationId && event.dictationId !== currentId)) {
      return;
    }
    if (currentPhase !== "recording" && currentPhase !== "finalizing") {
      return;
    }

    switch (event.kind) {
      case "ack":
        if (event.ackSeq > ackSeq()) {
          ackSeq.set(event.ackSeq);
        }
        break;
      case "finish_accepted":
        if (currentPhase === "recording" || currentPhase === "finalizing") {
          stopElapsedTimer(true);
          stopLevelMeter();
          releaseMuteHold();
          finishTimeoutMs.set(event.timeoutMs);
          phase.set("finalizing");
        }
        break;
      case "partial":
        partialText.set(event.text);
        break;
      case "final": {
        const combined = combineCommittedAndFinal(committedSegments(), event.text);
        stopElapsedTimer(true);
        stopLevelMeter();
        releaseMuteHold();
        dictationId.set(null);
        partialText.set("");
        committedSegments.set([]);
        errorInfo.set(null);
        permissionDenied.set(false);
        appSettingsAvailable.set(false);
        elapsedMs.set(0);
        if (combined) {
          emptyReason.set(null);
          phase.set("idle");
          options.onFinalText?.(combined);
        } else {
          emptyReason.set("no-transcript");
          phase.set("empty");
          options.onEmpty?.("no-transcript");
        }
        break;
      }
      case "error": {
        const denied = isPermissionDeniedError({
          code: event.code,
          message: event.message,
        });
        enterError(
          activeAttemptId,
          event.code,
          event.message,
          event.retryable,
          denied,
          event.committedText,
        );
        break;
      }
    }
  });

  const startInternal = async (preserveCommitted: boolean) => {
    if (disposed) return;
    const current = phase();
    if (current !== "idle" && current !== "error" && current !== "empty") return;

    attemptSeq += 1;
    const attempt = attemptSeq;
    activeAttemptId = attempt;
    pendingReleaseAfterStart = false;

    const prompt = buildTranscriptionPrompt(options.getPromptContext?.());
    lastPrompt.set(prompt);
    partialText.set("");
    if (!preserveCommitted) {
      committedSegments.set([]);
    }
    ackSeq.set(-1);
    finishTimeoutMs.set(null);
    elapsedMs.set(0);
    emptyReason.set(null);
    errorInfo.set(null);
    permissionDenied.set(false);
    appSettingsAvailable.set(false);
    dictationId.set(null);
    phase.set("requesting_permission");

    try {
      const started = await options.adapter.start({
        transcriptionPrompt: prompt,
      });
      if (disposed || attempt !== activeAttemptId) {
        markIdCancelled(started.dictationId);
        void options.adapter.cancel(started.dictationId).catch(() => {});
        return;
      }
      dictationId.set(started.dictationId);
      phase.set("recording");
      acquireMuteHold(`dictation:${started.dictationId}:${attempt}`);
      startElapsedTimer();
      startLevelMeter();

      if (pendingReleaseAfterStart) {
        pendingReleaseAfterStart = false;
        await finishInternal();
      }
    } catch (err) {
      if (disposed || attempt !== activeAttemptId) return;
      const parts = extractErrorParts(err);
      const denied = isPermissionDeniedError(err);
      enterError(attempt, parts.code, parts.message, true, denied, null);
    }
  };

  const finishInternal = async () => {
    if (disposed) return;
    const current = phase();
    if (current === "requesting_permission") {
      pendingReleaseAfterStart = true;
      return;
    }
    if (current !== "recording") return;
    const id = dictationId();
    if (!id) return;

    const attempt = activeAttemptId;
    stopElapsedTimer(true);
    stopLevelMeter();
    releaseMuteHold();
    phase.set("finalizing");

    try {
      const finishResult = await options.adapter.finish(id);
      if (disposed || attempt !== activeAttemptId) return;
      if (finishResult && typeof finishResult === "object" && finishResult.empty) {
        const reason = finishResult.reason ?? "no-audio";
        dictationId.set(null);
        partialText.set("");
        elapsedMs.set(0);
        emptyReason.set(reason);
        phase.set("empty");
        options.onEmpty?.(reason);
      }
    } catch (err) {
      if (disposed || attempt !== activeAttemptId) return;
      const parts = extractErrorParts(err);
      const denied = isPermissionDeniedError(err);
      enterError(attempt, parts.code, parts.message, true, denied, null);
    }
  };

  const cancelInternal = async () => {
    if (disposed) return;
    const prevId = dictationId();
    markIdCancelled(prevId);
    activeAttemptId = ++attemptSeq;
    pendingReleaseAfterStart = false;
    stopElapsedTimer(false);
    stopLevelMeter();
    releaseMuteHold();
    dictationId.set(null);
    partialText.set("");
    committedSegments.set([]);
    elapsedMs.set(0);
    ackSeq.set(-1);
    finishTimeoutMs.set(null);
    emptyReason.set(null);
    errorInfo.set(null);
    permissionDenied.set(false);
    appSettingsAvailable.set(false);
    phase.set("idle");

    if (prevId) {
      try {
        await options.adapter.cancel(prevId);
      } catch {
        // Already cancelled locally; ignore transport errors during cancel.
      }
    }
  };

  return {
    phase,
    mode,
    dictationId,
    partialText,
    committedSegments,
    elapsedMs,
    ackSeq,
    finishTimeoutMs,
    emptyReason,
    errorInfo,
    permissionDenied,
    appSettingsAvailable,
    lastPrompt,
    setMode(nextMode) {
      mode.set(nextMode);
    },
    bindLevelMeter(target) {
      levelTarget = target;
      if (phase() === "recording") {
        startLevelMeter();
      }
    },
    start() {
      return startInternal(false);
    },
    finish() {
      return finishInternal();
    },
    cancel() {
      return cancelInternal();
    },
    retry() {
      return startInternal(true);
    },
    dismissError() {
      if (phase() !== "error") return;
      activeAttemptId = ++attemptSeq;
      partialText.set("");
      committedSegments.set([]);
      errorInfo.set(null);
      permissionDenied.set(false);
      appSettingsAvailable.set(false);
      dictationId.set(null);
      elapsedMs.set(0);
      phase.set("idle");
    },
    dismissEmpty() {
      if (phase() !== "empty") return;
      activeAttemptId = ++attemptSeq;
      emptyReason.set(null);
      partialText.set("");
      dictationId.set(null);
      elapsedMs.set(0);
      phase.set("idle");
    },
    async openSettings() {
      if (!options.adapter.openAppSettings) return false;
      try {
        return await options.adapter.openAppSettings();
      } catch {
        return false;
      }
    },
    handlePress() {
      if (mode() !== "toggle") return;
      const current = phase();
      if (current === "idle" || current === "error" || current === "empty") {
        void startInternal(current === "error");
      } else if (current === "recording") {
        void finishInternal();
      }
    },
    handlePressDown() {
      if (mode() !== "pushToTalk") return;
      const current = phase();
      if (current === "idle" || current === "error" || current === "empty") {
        void startInternal(current === "error");
      }
    },
    handlePressUp() {
      if (mode() !== "pushToTalk") return;
      void finishInternal();
    },
    dispose() {
      if (disposed) return;
      disposed = true;
      const prevId = dictationId();
      markIdCancelled(prevId);
      activeAttemptId = ++attemptSeq;
      pendingReleaseAfterStart = false;
      stopElapsedTimer(false);
      stopLevelMeter();
      releaseMuteHold();
      unsubscribe();
      if (prevId) {
        void options.adapter.cancel(prevId).catch(() => {});
      }
    },
  };
}

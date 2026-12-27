import { batch, signal, type AnimatedValue } from "nsh";
import type {
  HostApi,
  VoiceCapabilitiesDto,
  VoiceModeResultDto,
  VoiceSessionStateDto,
  VoiceSpeechEventDto,
} from "lyrel-native";

/** Reactive UI state of the Realtime Voice session. */
export type VoiceUiState =
  | "idle"
  | "connecting"
  | "listening"
  | "thinking"
  | "speaking"
  | "interrupted"
  | "suspended"
  | "error";

/** Desktop presentation mode for the Realtime Voice panel. */
export type VoiceDockMode = "floating" | "docked";

/** Origin of the most recent Barge-in interruption. */
export type VoiceBargeInReason = "vad" | "manual";

/** Stable error codes surfaced with guided recovery states in the UI. */
export type VoiceErrorCode =
  | "voice_mode_disabled"
  | "missing_local_models"
  | "permission_denied"
  | "disconnected"
  | "host_error"
  | string;

/** One transcript or assistant excerpt synchronized with the Agent session Timeline. */
export interface VoiceTimelineSyncEntry {
  readonly kind: "user" | "assistant";
  readonly text: string;
  readonly hostId: string | null;
  readonly agentId: string | null;
  readonly timestampMs: number;
}

/** Injectable adapter matching the `HostApi` Realtime Voice surface. */
export interface VoiceHostAdapter {
  voiceCapabilities(): VoiceCapabilitiesDto;
  setVoiceMode(
    enabled: boolean,
    agentId?: string | null,
    useSynthetic?: boolean | null,
  ): Promise<VoiceModeResultDto>;
  sendVoicePcmBase64(
    pcm16leBase64: string,
    sourceRateHz?: number | null,
    isLast?: boolean | null,
  ): Promise<void>;
  setVoiceMuted(muted: boolean): void;
  abortVoiceTurn(): Promise<void>;
  ackAudioPlayed(id: string): Promise<void>;
  suspendVoiceSession(reason?: string | null): Promise<void>;
  voiceSessionState(): VoiceSessionStateDto;
  runVoiceLevelMeter(target: AnimatedValue): Promise<void>;
  unbindVoiceLevelMeter(): void;
  onVoiceSpeechEvent(listener: (event: VoiceSpeechEventDto) => void): () => void;
  dispose?(): void;
}

/** Options controlling callbacks when creating a [`VoiceSessionStore`]. */
export interface VoiceSessionStoreOptions {
  /** Fired whenever inbound voice transcription or assistant text syncs to the Timeline. */
  onTimelineSync?: (entry: VoiceTimelineSyncEntry) => void;
  /** Fired when the user activates "Open Timeline". */
  onOpenTimeline?: (target: { hostId: string | null; agentId: string | null }) => void;
  /** Fired when the user activates "Open Speech settings" from a guided error card. */
  onOpenSpeechSettings?: () => void;
  /** Optional clock provider for deterministic tests. */
  now?: () => number;
}

/** Parameters accepted by `openPanel`. */
export interface OpenVoicePanelOptions {
  readonly hostId?: string | null;
  readonly agentId?: string | null;
  readonly adapter?: VoiceHostAdapter | null;
  readonly restoreFocus?: () => void;
  readonly autoStart?: boolean;
  readonly useSynthetic?: boolean;
}

/** Wraps a real `lyrel-native` [`HostApi`] into a [`VoiceHostAdapter`]. */
export function createHostApiVoiceAdapter(
  api: HostApi,
  opts?: { owned?: boolean },
): VoiceHostAdapter {
  const owned = opts?.owned === true;
  return {
    voiceCapabilities: () => api.voiceCapabilities,
    setVoiceMode: (enabled, agentId, useSynthetic) =>
      api.setVoiceMode(enabled, agentId ?? null, useSynthetic ?? null),
    sendVoicePcmBase64: (pcm16leBase64, sourceRateHz, isLast) =>
      api.sendVoicePcmBase64(pcm16leBase64, sourceRateHz ?? null, isLast ?? null),
    setVoiceMuted: (muted) => api.setVoiceMuted(muted),
    abortVoiceTurn: () => api.abortVoiceTurn(),
    ackAudioPlayed: (id) => api.ackAudioPlayed(id),
    suspendVoiceSession: (reason) => api.suspendVoiceSession(reason ?? null),
    voiceSessionState: () => api.voiceSessionState(),
    runVoiceLevelMeter: (target) => api.runVoiceLevelMeter(target),
    unbindVoiceLevelMeter: () => api.unbindVoiceLevelMeter(),
    onVoiceSpeechEvent: (listener) => api.onVoiceSpeechEvent(listener),
    dispose: owned ? () => api.dispose() : undefined,
  };
}

const ACTIVE_VOICE_STATES: ReadonlySet<VoiceUiState> = new Set([
  "connecting",
  "listening",
  "thinking",
  "speaking",
  "interrupted",
]);

const MAX_EXCERPTS = 20;

function isVoiceUiState(value: string): value is VoiceUiState {
  return (
    value === "idle" ||
    value === "connecting" ||
    value === "listening" ||
    value === "thinking" ||
    value === "speaking" ||
    value === "interrupted" ||
    value === "suspended" ||
    value === "error"
  );
}

function classifyErrorCode(code?: string | null, message?: string | null): VoiceErrorCode {
  if (code && code.trim().length > 0) return code.trim();
  const hay = (message ?? "").toLowerCase();
  if (hay.includes("voice_mode_disabled") || hay.includes("voice mode is disabled")) {
    return "voice_mode_disabled";
  }
  if (hay.includes("missing_local_models") || hay.includes("missing model")) {
    return "missing_local_models";
  }
  if (hay.includes("permission") || hay.includes("err_access_denied")) {
    return "permission_denied";
  }
  if (hay.includes("disconnect")) {
    return "disconnected";
  }
  return "host_error";
}

function parseEventPayload(raw: string): Record<string, unknown> | null {
  try {
    const parsed = JSON.parse(raw) as unknown;
    return parsed && typeof parsed === "object" ? (parsed as Record<string, unknown>) : null;
  } catch {
    return null;
  }
}

/** Formats elapsed milliseconds into a `MM:SS` string for `tabular-nums` clocks. */
export function formatElapsedMmSs(elapsedMs: number): string {
  const totalSec = Math.max(0, Math.floor(elapsedMs / 1000));
  const mins = Math.floor(totalSec / 60);
  const secs = totalSec % 60;
  return `${String(mins).padStart(2, "0")}:${String(secs).padStart(2, "0")}`;
}

/** Returns whether a [`VoiceUiState`] represents an active live session. */
export function isActiveVoiceState(state: VoiceUiState): boolean {
  return ACTIVE_VOICE_STATES.has(state);
}

/**
 * Single-writer TSX mirror & UI controller for Realtime Voice sessions.
 *
 * Audio capture, local TTS playback queue flushing, barge-in handling, level metering,
 * and `KeepAwake` lease tokens remain owned by Rust (`HostApi`). This store holds only
 * the synchronized reactive view plus transient UI state (`panelOpen`, `dockMode`).
 */
export interface VoiceSessionStore {
  state(): VoiceUiState;
  muted(): boolean;
  dockMode(): VoiceDockMode;
  panelOpen(): boolean;
  hostId(): string | null;
  agentId(): string | null;
  transcriptExcerpt(): string;
  assistantExcerpt(): string;
  excerpts(): readonly VoiceTimelineSyncEntry[];
  bargeInCount(): number;
  lastBargeInReason(): VoiceBargeInReason | null;
  errorCode(): VoiceErrorCode | null;
  errorMessage(): string | null;
  suspendReason(): string | null;
  keepAwakeActive(): boolean;
  startedAtMs(): number | null;
  isActive(): boolean;

  setCallbacks(callbacks: Partial<VoiceSessionStoreOptions>): () => void;
  attachHost(
    hostId: string,
    adapter: VoiceHostAdapter,
    agentId?: string | null,
  ): void;
  detachHost(reason?: string): void;
  openPanel(options?: OpenVoicePanelOptions): Promise<void>;
  closePanel(reason?: string): Promise<void>;
  startSession(options?: {
    agentId?: string | null;
    useSynthetic?: boolean;
  }): Promise<boolean>;
  toggleMute(): void;
  setMuted(muted: boolean): void;
  interruptTurn(): Promise<void>;
  endSession(reason?: string): Promise<void>;
  suspend(reason: string): Promise<void>;
  setDockMode(mode: VoiceDockMode): void;
  toggleDockMode(): void;
  bindLevelMeter(target: AnimatedValue): () => void;
  handleLifecycleChange(next: "active" | "inactive" | "background"): Promise<void>;
  handleHostDisconnect(): Promise<void>;
  jumpToTimeline(): void;
  openSpeechSettings(): void;
  reset(): void;
}

/** Creates an isolated [`VoiceSessionStore`] (singleton for app shell, per-test in E2E). */
export function createVoiceSessionStore(
  initialOptions?: VoiceSessionStoreOptions,
): VoiceSessionStore {
  let options: VoiceSessionStoreOptions = { ...initialOptions };
  const now = () => options.now?.() ?? Date.now();

  const stateSig = signal<VoiceUiState>("idle");
  const mutedSig = signal(false);
  const dockModeSig = signal<VoiceDockMode>("floating");
  const panelOpenSig = signal(false);
  const hostIdSig = signal<string | null>(null);
  const agentIdSig = signal<string | null>(null);
  const transcriptSig = signal("");
  const assistantSig = signal("");
  const excerptsSig = signal<VoiceTimelineSyncEntry[]>([]);
  const bargeInCountSig = signal(0);
  const lastBargeInReasonSig = signal<VoiceBargeInReason | null>(null);
  const errorCodeSig = signal<VoiceErrorCode | null>(null);
  const errorMessageSig = signal<string | null>(null);
  const suspendReasonSig = signal<string | null>(null);
  const keepAwakeActiveSig = signal(false);
  const startedAtMsSig = signal<number | null>(null);

  let activeAdapter: VoiceHostAdapter | null = null;
  let unsubscribeEvents: (() => void) | null = null;
  let pendingRestoreFocus: (() => void) | null = null;
  let startSeq = 0;

  const pushExcerpt = (kind: "user" | "assistant", text: string, eventAgentId: string | null) => {
    const trimmed = text.trim();
    if (!trimmed) return;
    const entry: VoiceTimelineSyncEntry = {
      kind,
      text: trimmed,
      hostId: hostIdSig(),
      agentId: eventAgentId ?? agentIdSig(),
      timestampMs: now(),
    };
    batch(() => {
      if (kind === "user") {
        transcriptSig.set(trimmed);
      } else {
        assistantSig.set(trimmed);
      }
      if (eventAgentId && eventAgentId !== agentIdSig()) {
        agentIdSig.set(eventAgentId);
      }
      excerptsSig.update((prev) => {
        const next = [...prev, entry];
        return next.length > MAX_EXCERPTS ? next.slice(next.length - MAX_EXCERPTS) : next;
      });
    });
    options.onTimelineSync?.(entry);
  };

  const handleVoiceEvent = (event: VoiceSpeechEventDto): void => {
    const payload = parseEventPayload(event.payloadJson);
    if (!payload) return;
    const eventAgentId =
      typeof payload.agentId === "string" && payload.agentId.trim().length > 0
        ? payload.agentId.trim()
        : null;

    switch (event.kind) {
      case "voice_input_state": {
        const rawState = typeof payload.state === "string" ? payload.state.trim() : "";
        if (!isVoiceUiState(rawState)) return;
        batch(() => {
          stateSig.set(rawState);
          if (eventAgentId) agentIdSig.set(eventAgentId);
          if (rawState === "interrupted") {
            bargeInCountSig.update((n) => n + 1);
            lastBargeInReasonSig.set("vad");
            errorCodeSig.set(null);
            errorMessageSig.set(null);
          } else if (rawState === "listening" || rawState === "thinking" || rawState === "speaking") {
            if (startedAtMsSig() === null) startedAtMsSig.set(now());
            suspendReasonSig.set(null);
            errorCodeSig.set(null);
            errorMessageSig.set(null);
          } else if (rawState === "idle" || rawState === "suspended" || rawState === "error") {
            keepAwakeActiveSig.set(false);
            startedAtMsSig.set(null);
            if (rawState === "suspended" && typeof payload.reason === "string") {
              suspendReasonSig.set(payload.reason);
            }
          }
        });
        break;
      }
      case "transcription_result": {
        const text = typeof payload.text === "string" ? payload.text : "";
        if (text.trim().length > 0) {
          pushExcerpt("user", text, eventAgentId);
        }
        break;
      }
      case "assistant_chunk": {
        const text = typeof payload.text === "string" ? payload.text : "";
        if (text.trim().length > 0) {
          pushExcerpt("assistant", text, eventAgentId);
        }
        break;
      }
      case "set_voice_mode_response": {
        const enabled = payload.enabled === true;
        const code = typeof payload.errorCode === "string" ? payload.errorCode : null;
        const message = typeof payload.error === "string" ? payload.error : null;
        if (!enabled && (code || message)) {
          batch(() => {
            stateSig.set("error");
            errorCodeSig.set(classifyErrorCode(code, message));
            errorMessageSig.set(message ?? code);
            keepAwakeActiveSig.set(false);
            startedAtMsSig.set(null);
          });
        }
        break;
      }
      case "audio_output": {
        // Deliberately ignore raw PCM bytes in TSX — Rust owns playback queue & barge-in flush.
        break;
      }
      default:
        break;
    }
  };

  const detachListenerOnly = () => {
    if (unsubscribeEvents) {
      unsubscribeEvents();
      unsubscribeEvents = null;
    }
    try {
      activeAdapter?.unbindVoiceLevelMeter();
    } catch {
      // Ignore unbind errors after host teardown.
    }
  };

  const disposeIfOwned = (adapter: VoiceHostAdapter | null) => {
    if (!adapter?.dispose) return;
    try {
      adapter.dispose();
    } catch {
      // Ignore disposal errors during teardown.
    }
  };

  const syncFromAdapter = (adapter: VoiceHostAdapter) => {
    try {
      const snap = adapter.voiceSessionState();
      batch(() => {
        if (snap.active && isVoiceUiState(snap.state)) {
          stateSig.set(snap.state);
          if (startedAtMsSig() === null) startedAtMsSig.set(now());
        } else if (snap.state === "suspended") {
          stateSig.set("suspended");
        }
        mutedSig.set(snap.muted);
        keepAwakeActiveSig.set(snap.keepAwakeActive);
        if (snap.agentId) agentIdSig.set(snap.agentId);
        if (snap.lastTranscript) transcriptSig.set(snap.lastTranscript);
        if (snap.lastAssistantText) assistantSig.set(snap.lastAssistantText);
      });
    } catch {
      // Ignore transient snapshot errors on detached/stub adapters.
    }
  };

  const attachHost = (
    hostId: string,
    adapter: VoiceHostAdapter,
    agentId?: string | null,
  ): void => {
    if (activeAdapter === adapter && hostIdSig() === hostId) {
      if (agentId !== undefined) agentIdSig.set(agentId ?? null);
      return;
    }
    const prevAdapter = activeAdapter;
    detachListenerOnly();
    activeAdapter = adapter;
    disposeIfOwned(prevAdapter);
    batch(() => {
      hostIdSig.set(hostId);
      if (agentId !== undefined) agentIdSig.set(agentId ?? null);
    });
    unsubscribeEvents = adapter.onVoiceSpeechEvent(handleVoiceEvent);
    syncFromAdapter(adapter);
  };

  const suspend = async (reason: string): Promise<void> => {
    const adapter = activeAdapter;
    const wasActive = isActiveVoiceState(stateSig()) || keepAwakeActiveSig();
    startSeq += 1;
    batch(() => {
      keepAwakeActiveSig.set(false);
      mutedSig.set(false);
      startedAtMsSig.set(null);
      suspendReasonSig.set(reason);
      if (wasActive || stateSig() !== "error") {
        stateSig.set("suspended");
      }
    });
    if (adapter) {
      try {
        adapter.unbindVoiceLevelMeter();
      } catch {
        // Ignore unbind errors during suspend.
      }
      try {
        await adapter.suspendVoiceSession(reason);
      } catch {
        // Suspend must still release local state cleanly even if daemon is unreachable.
      }
    }
  };

  const detachHost = (reason?: string): void => {
    const adapter = activeAdapter;
    const hadActive = isActiveVoiceState(stateSig()) || keepAwakeActiveSig();
    if (hadActive) {
      const suspending = suspend(reason ?? "host_disconnected");
      detachListenerOnly();
      activeAdapter = null;
      hostIdSig.set(null);
      void suspending.finally(() => {
        disposeIfOwned(adapter);
      });
      return;
    }
    detachListenerOnly();
    activeAdapter = null;
    hostIdSig.set(null);
    disposeIfOwned(adapter);
  };

  const startSession = async (startOpts?: {
    agentId?: string | null;
    useSynthetic?: boolean;
  }): Promise<boolean> => {
    const adapter = activeAdapter;
    if (!adapter) {
      batch(() => {
        stateSig.set("error");
        errorCodeSig.set("disconnected");
        errorMessageSig.set("No connected Daemon host.");
        keepAwakeActiveSig.set(false);
      });
      return false;
    }

    const seq = ++startSeq;
    const targetAgentId = startOpts?.agentId !== undefined ? startOpts.agentId : agentIdSig();
    batch(() => {
      stateSig.set("connecting");
      errorCodeSig.set(null);
      errorMessageSig.set(null);
      suspendReasonSig.set(null);
      mutedSig.set(false);
      if (targetAgentId !== undefined) agentIdSig.set(targetAgentId ?? null);
    });

    try {
      const result = await adapter.setVoiceMode(
        true,
        targetAgentId ?? null,
        startOpts?.useSynthetic ?? null,
      );
      if (seq !== startSeq) return false;
      if (!result.enabled || result.errorCode || result.error) {
        const code = classifyErrorCode(result.errorCode, result.error);
        batch(() => {
          stateSig.set("error");
          errorCodeSig.set(code);
          errorMessageSig.set(result.error ?? code);
          keepAwakeActiveSig.set(false);
          startedAtMsSig.set(null);
        });
        return false;
      }

      const snap = adapter.voiceSessionState();
      batch(() => {
        stateSig.set(isVoiceUiState(snap.state) && snap.state !== "idle" ? snap.state : "listening");
        agentIdSig.set(result.agentId ?? targetAgentId ?? snap.agentId ?? null);
        keepAwakeActiveSig.set(snap.keepAwakeActive);
        startedAtMsSig.set(now());
        errorCodeSig.set(null);
        errorMessageSig.set(null);
        suspendReasonSig.set(null);
      });
      return true;
    } catch (err) {
      if (seq !== startSeq) return false;
      const msg = err instanceof Error ? err.message : String(err);
      const code = classifyErrorCode(null, msg);
      batch(() => {
        stateSig.set("error");
        errorCodeSig.set(code);
        errorMessageSig.set(msg);
        keepAwakeActiveSig.set(false);
        startedAtMsSig.set(null);
      });
      return false;
    }
  };

  const openPanel = async (openOpts?: OpenVoicePanelOptions): Promise<void> => {
    if (openOpts?.restoreFocus) {
      pendingRestoreFocus = openOpts.restoreFocus;
    }
    if (openOpts?.adapter && openOpts.hostId) {
      attachHost(openOpts.hostId, openOpts.adapter, openOpts.agentId);
    } else if (openOpts?.agentId !== undefined) {
      agentIdSig.set(openOpts.agentId ?? null);
    }
    panelOpenSig.set(true);
    if (openOpts?.autoStart !== false && activeAdapter && !isActiveVoiceState(stateSig())) {
      await startSession({
        agentId: openOpts?.agentId,
        useSynthetic: openOpts?.useSynthetic,
      });
    }
  };

  const closePanel = async (reason?: string): Promise<void> => {
    const restore = pendingRestoreFocus;
    pendingRestoreFocus = null;
    panelOpenSig.set(false);
    if (isActiveVoiceState(stateSig()) || keepAwakeActiveSig()) {
      await suspend(reason ?? "panel_closed");
    } else {
      try {
        activeAdapter?.unbindVoiceLevelMeter();
      } catch {
        // Ignore teardown errors.
      }
    }
    if (activeAdapter?.dispose) {
      const owned = activeAdapter;
      detachListenerOnly();
      activeAdapter = null;
      disposeIfOwned(owned);
    }
    restore?.();
  };

  const setMuted = (muted: boolean): void => {
    mutedSig.set(muted);
    activeAdapter?.setVoiceMuted(muted);
  };

  const toggleMute = (): void => {
    setMuted(!mutedSig());
  };

  const interruptTurn = async (): Promise<void> => {
    batch(() => {
      stateSig.set("interrupted");
      bargeInCountSig.update((n) => n + 1);
      lastBargeInReasonSig.set("manual");
      errorCodeSig.set(null);
      errorMessageSig.set(null);
    });
    try {
      await activeAdapter?.abortVoiceTurn();
    } catch {
      // Visual interruption feedback stays responsive even if RPC races with turn end.
    }
  };

  const endSession = async (reason?: string): Promise<void> => {
    await suspend(reason ?? "user_ended");
    stateSig.set("idle");
    const restore = pendingRestoreFocus;
    pendingRestoreFocus = null;
    panelOpenSig.set(false);
    if (activeAdapter?.dispose) {
      const owned = activeAdapter;
      detachListenerOnly();
      activeAdapter = null;
      disposeIfOwned(owned);
    }
    restore?.();
  };

  const bindLevelMeter = (target: AnimatedValue): (() => void) => {
    const adapter = activeAdapter;
    if (!adapter) {
      target.set(0);
      return () => {};
    }
    void adapter.runVoiceLevelMeter(target).catch(() => {
      target.set(0);
    });
    return () => {
      try {
        adapter.unbindVoiceLevelMeter();
      } catch {
        // Ignore unbind errors after disconnect.
      }
    };
  };

  const handleLifecycleChange = async (
    next: "active" | "inactive" | "background",
  ): Promise<void> => {
    if (next === "background" || next === "inactive") {
      if (isActiveVoiceState(stateSig()) || keepAwakeActiveSig()) {
        await suspend(next === "background" ? "app_background" : "app_inactive");
      }
    }
  };

  const handleHostDisconnect = async (): Promise<void> => {
    const wasActive = isActiveVoiceState(stateSig()) || keepAwakeActiveSig();
    if (wasActive) {
      await suspend("host_disconnected");
      batch(() => {
        errorCodeSig.set("disconnected");
        errorMessageSig.set("Disconnected from Daemon.");
      });
    }
  };

  const reset = (): void => {
    const prevAdapter = activeAdapter;
    detachListenerOnly();
    activeAdapter = null;
    disposeIfOwned(prevAdapter);
    pendingRestoreFocus = null;
    startSeq += 1;
    batch(() => {
      stateSig.set("idle");
      mutedSig.set(false);
      dockModeSig.set("floating");
      panelOpenSig.set(false);
      hostIdSig.set(null);
      agentIdSig.set(null);
      transcriptSig.set("");
      assistantSig.set("");
      excerptsSig.set([]);
      bargeInCountSig.set(0);
      lastBargeInReasonSig.set(null);
      errorCodeSig.set(null);
      errorMessageSig.set(null);
      suspendReasonSig.set(null);
      keepAwakeActiveSig.set(false);
      startedAtMsSig.set(null);
    });
  };

  return {
    state: () => stateSig(),
    muted: () => mutedSig(),
    dockMode: () => dockModeSig(),
    panelOpen: () => panelOpenSig(),
    hostId: () => hostIdSig(),
    agentId: () => agentIdSig(),
    transcriptExcerpt: () => transcriptSig(),
    assistantExcerpt: () => assistantSig(),
    excerpts: () => excerptsSig(),
    bargeInCount: () => bargeInCountSig(),
    lastBargeInReason: () => lastBargeInReasonSig(),
    errorCode: () => errorCodeSig(),
    errorMessage: () => errorMessageSig(),
    suspendReason: () => suspendReasonSig(),
    keepAwakeActive: () => keepAwakeActiveSig(),
    startedAtMs: () => startedAtMsSig(),
    isActive: () => isActiveVoiceState(stateSig()),

    setCallbacks: (callbacks) => {
      const prev = { ...options };
      options = { ...options, ...callbacks };
      return () => {
        const next: VoiceSessionStoreOptions = { ...options };
        if (
          callbacks.onTimelineSync !== undefined &&
          next.onTimelineSync === callbacks.onTimelineSync
        ) {
          next.onTimelineSync = prev.onTimelineSync;
        }
        if (
          callbacks.onOpenTimeline !== undefined &&
          next.onOpenTimeline === callbacks.onOpenTimeline
        ) {
          next.onOpenTimeline = prev.onOpenTimeline;
        }
        if (
          callbacks.onOpenSpeechSettings !== undefined &&
          next.onOpenSpeechSettings === callbacks.onOpenSpeechSettings
        ) {
          next.onOpenSpeechSettings = prev.onOpenSpeechSettings;
        }
        if (callbacks.now !== undefined && next.now === callbacks.now) {
          next.now = prev.now;
        }
        options = next;
      };
    },
    attachHost,
    detachHost,
    openPanel,
    closePanel,
    startSession,
    toggleMute,
    setMuted,
    interruptTurn,
    endSession,
    suspend,
    setDockMode: (mode) => dockModeSig.set(mode),
    toggleDockMode: () =>
      dockModeSig.set(dockModeSig() === "floating" ? "docked" : "floating"),
    bindLevelMeter,
    handleLifecycleChange,
    handleHostDisconnect,
    jumpToTimeline: () =>
      options.onOpenTimeline?.({ hostId: hostIdSig(), agentId: agentIdSig() }),
    openSpeechSettings: () => options.onOpenSpeechSettings?.(),
    reset,
  };
}

/** Shared application-wide Realtime Voice store instance. */
export const voiceSessionStore: VoiceSessionStore = createVoiceSessionStore();

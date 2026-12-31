import {
  cleanup,
  effect,
  lifecycle,
  mount,
  platform,
  signal,
  Storage,
  Text,
  View,
  type AnimatedValue,
  type JSX,
} from "nsh";
import { Window } from "nsh/desktop";
import { setLocale } from "nsh/i18n";
import type {
  VoiceModeResultDto,
  VoiceSessionStateDto,
  VoiceSpeechEventDto,
} from "lyrel-native";
import { MobileSheetStack } from "../components/MobileSheetStack";
import {
  clearMobileSheets,
  pushMobileSheetTab,
} from "../store";
import { Button, Surface } from "../ui";
import {
  DesktopRealtimeVoiceHost,
  RealtimeVoiceOverlay,
  voiceSessionStore,
  type VoiceHostAdapter,
  type VoiceTimelineSyncEntry,
} from "./index";

export const VOICE_FIXTURE_MODE_KEY = "lyrel.fixture.voice.mode";

type FixtureMode =
  | "ready"
  | "voice_mode_disabled"
  | "missing_local_models";

function createFakeVoiceAdapter(
  mode: FixtureMode,
  counters: {
    abortCount: () => void;
    suspendReason: (reason: string | null) => void;
    mutedChange: (muted: boolean) => void;
    meterBound: (bound: boolean) => void;
    levelMeterRef: (anim: AnimatedValue | null) => void;
    onEmitSetter: (emit: (event: VoiceSpeechEventDto) => void) => void;
  },
): VoiceHostAdapter {
  const listeners = new Set<(event: VoiceSpeechEventDto) => void>();
  let active = false;
  let state = "idle";
  let muted = false;
  let keepAwake = false;
  let agentId: string | null = "agent-voice-1";
  let lastTranscript: string | null = null;
  let lastAssistantText: string | null = null;

  const emit = (event: VoiceSpeechEventDto) => {
    try {
      const payload = JSON.parse(event.payloadJson) as Record<string, unknown>;
      if (event.kind === "voice_input_state" && typeof payload.state === "string") {
        state = payload.state;
        if (state === "idle" || state === "suspended") {
          active = false;
          keepAwake = false;
        }
      } else if (event.kind === "transcription_result" && typeof payload.text === "string") {
        lastTranscript = payload.text;
      } else if (event.kind === "assistant_chunk" && typeof payload.text === "string") {
        lastAssistantText = payload.text;
      }
    } catch {
      // Ignore malformed JSON in fixture emit.
    }
    for (const listener of listeners) {
      listener(event);
    }
  };
  counters.onEmitSetter(emit);

  return {
    voiceCapabilities: () => ({
      dictation: true,
      voice: mode === "ready",
    }),
    setVoiceMode: async (enabled, requestedAgentId): Promise<VoiceModeResultDto> => {
      if (!enabled) {
        active = false;
        state = "idle";
        keepAwake = false;
        return { enabled: false, agentId: requestedAgentId ?? agentId };
      }
      if (mode === "voice_mode_disabled") {
        return {
          enabled: false,
          errorCode: "voice_mode_disabled",
          error: "Voice mode is disabled on this Daemon.",
        };
      }
      if (mode === "missing_local_models") {
        return {
          enabled: false,
          errorCode: "missing_local_models",
          error: "Missing local models: parakeet-stt, silero-vad.",
        };
      }
      active = true;
      state = "listening";
      keepAwake = true;
      muted = false;
      agentId = requestedAgentId ?? agentId;
      return {
        enabled: true,
        agentId,
      };
    },
    sendVoicePcmBase64: async () => {},
    setVoiceMuted: (nextMuted) => {
      muted = nextMuted;
      counters.mutedChange(nextMuted);
    },
    abortVoiceTurn: async () => {
      state = "interrupted";
      counters.abortCount();
    },
    ackAudioPlayed: async () => {},
    suspendVoiceSession: async (reason) => {
      active = false;
      state = "suspended";
      keepAwake = false;
      muted = false;
      counters.suspendReason(reason ?? null);
    },
    voiceSessionState: (): VoiceSessionStateDto => ({
      active,
      state,
      agentId,
      muted,
      useSynthetic: true,
      queuedPlaybackBytes: 0,
      pendingPlaybackIds: [],
      keepAwakeActive: keepAwake,
      levelRms: 0,
      lastTranscript,
      lastAssistantText,
      lastError: null,
    }),
    runVoiceLevelMeter: async (target) => {
      counters.meterBound(true);
      counters.levelMeterRef(target);
      target.set(0.45);
    },
    unbindVoiceLevelMeter: () => {
      counters.meterBound(false);
      counters.levelMeterRef(null);
    },
    onVoiceSpeechEvent: (listener) => {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
  };
}

function FixtureApp(): JSX.Element {
  const abortCount = signal(0);
  const lastSuspendReason = signal("none");
  const lastMuted = signal("false");
  const meterBound = signal("false");
  const focusRestoredCount = signal(0);
  const settingsJumpCount = signal(0);
  const timelineJumpTarget = signal("none");
  const syncedEntries = signal<VoiceTimelineSyncEntry[]>([]);
  const activeMode = signal<FixtureMode>("ready");
  const modeReady = signal(false);

  let emitEvent: (event: VoiceSpeechEventDto) => void = () => {};
  let activeAnim: AnimatedValue | null = null;
  let activeAdapter: VoiceHostAdapter | null = null;

  const setupAdapter = (mode: FixtureMode) => {
    const adapter = createFakeVoiceAdapter(mode, {
      abortCount: () => abortCount.update((n) => n + 1),
      suspendReason: (reason) => {
        queueMicrotask(() => lastSuspendReason.set(reason ?? "null"));
      },
      mutedChange: (muted) => lastMuted.set(String(muted)),
      meterBound: (bound) => {
        queueMicrotask(() => meterBound.set(String(bound)));
      },
      levelMeterRef: (anim) => {
        activeAnim = anim;
      },
      onEmitSetter: (emit) => {
        emitEvent = emit;
      },
    });
    activeAdapter = adapter;
    voiceSessionStore.attachHost("host-1", adapter, "agent-voice-1");
  };

  voiceSessionStore.setCallbacks({
    onTimelineSync: (entry) => {
      syncedEntries.update((prev) => [...prev, entry]);
    },
    onOpenTimeline: ({ hostId, agentId }) => {
      timelineJumpTarget.set(`${hostId ?? ""}:${agentId ?? ""}`);
    },
    onOpenSpeechSettings: () => {
      settingsJumpCount.update((n) => n + 1);
    },
  });

  // Read fixture mode from async Storage before attaching adapter.
  effect(() => {
    void Storage.getItem(VOICE_FIXTURE_MODE_KEY).then((rawMode) => {
      setLocale("en");
      voiceSessionStore.reset();
      clearMobileSheets();
      const mode: FixtureMode =
        rawMode === "voice_mode_disabled" || rawMode === "missing_local_models"
          ? rawMode
          : "ready";
      activeMode.set(mode);
      setupAdapter(mode);
      modeReady.set(true);
    });
  });

  // Observe lifecycle() for mobile Sheet fixture (desktop uses DesktopRealtimeVoiceHost).
  if (!platform.desktop) {
    effect(() => {
      const state = lifecycle();
      if (state === "background" || state === "inactive") {
        let alive = true;
        queueMicrotask(() => {
          if (alive) void voiceSessionStore.handleLifecycleChange(state);
        });
        cleanup(() => {
          alive = false;
        });
      }
    });
  }

  const openVoice = () => {
    const adapter = activeAdapter;
    if (!adapter) return;
    const restoreFocus = () => {
      focusRestoredCount.update((n) => n + 1);
    };
    if (!platform.desktop) {
      pushMobileSheetTab({
        id: "realtime-voice",
        target: {
          kind: "custom",
          key: "realtime-voice",
          title: "Realtime Voice",
        },
        detents: ["medium", "large"],
        restoreFocus,
      });
    }
    void voiceSessionStore.openPanel({
      hostId: "host-1",
      agentId: "agent-voice-1",
      adapter,
      // On mobile, MobileSheetStack owns focus restoration for the Sheet entry.
      restoreFocus: platform.desktop ? restoreFocus : undefined,
      autoStart: true,
      useSynthetic: true,
    });
  };

  return (
    <View testID="voice-fixture-root" class="flex-1 bg-background p-4 text-foreground">
      <Surface variant="card" class="gap-3 p-4">
        <Text role="header" class="text-base font-semibold text-foreground">
          Realtime Voice Fixture
        </Text>

        <View class="flex-row flex-wrap gap-2">
          <Button
            testID="fixture-open-voice-btn"
            variant="primary"
            size="md"
            onPress={openVoice}
          >
            Open Voice
          </Button>
          <Button
            testID="fixture-emit-thinking-btn"
            variant="outline"
            size="sm"
            onPress={() =>
              emitEvent({
                kind: "voice_input_state",
                hostId: "host-1",
                payloadJson: JSON.stringify({ state: "thinking", agentId: "agent-voice-1" }),
              })
            }
          >
            Sim Thinking
          </Button>
          <Button
            testID="fixture-emit-speaking-btn"
            variant="outline"
            size="sm"
            onPress={() =>
              emitEvent({
                kind: "voice_input_state",
                hostId: "host-1",
                payloadJson: JSON.stringify({ state: "speaking", agentId: "agent-voice-1" }),
              })
            }
          >
            Sim Speaking
          </Button>
          <Button
            testID="fixture-emit-interrupted-btn"
            variant="outline"
            size="sm"
            onPress={() =>
              emitEvent({
                kind: "voice_input_state",
                hostId: "host-1",
                payloadJson: JSON.stringify({ state: "interrupted", agentId: "agent-voice-1" }),
              })
            }
          >
            Sim Barge-in
          </Button>
          <Button
            testID="fixture-emit-transcript-btn"
            variant="outline"
            size="sm"
            onPress={() =>
              emitEvent({
                kind: "transcription_result",
                hostId: "host-1",
                payloadJson: JSON.stringify({
                  text: "Summarize the failing unit test",
                  agentId: "agent-voice-1",
                }),
              })
            }
          >
            Sim Transcript
          </Button>
          <Button
            testID="fixture-emit-assistant-btn"
            variant="outline"
            size="sm"
            onPress={() =>
              emitEvent({
                kind: "assistant_chunk",
                hostId: "host-1",
                payloadJson: JSON.stringify({
                  text: "One assertion failed in voiceSessionStore.",
                  agentId: "agent-voice-1",
                }),
              })
            }
          >
            Sim Assistant
          </Button>
          <Button
            testID="fixture-sim-disconnect-btn"
            variant="outline"
            size="sm"
            onPress={() => void voiceSessionStore.handleHostDisconnect()}
          >
            Sim Disconnect
          </Button>
          <Button
            testID="fixture-pulse-level-btn"
            variant="outline"
            size="sm"
            onPress={() => activeAnim?.set(0.85)}
          >
            Pulse Level
          </Button>
        </View>

        <View class="gap-1">
          <Text testID="fixture-mode" class="text-xs text-muted-foreground">
            {`mode=${activeMode()} ready=${String(modeReady())}`}
          </Text>
          <Text testID="fixture-abort-count" class="text-xs text-muted-foreground tabular-nums">
            {`abortCount=${abortCount()}`}
          </Text>
          <Text testID="fixture-suspend-reason" class="text-xs text-muted-foreground">
            {`suspendReason=${lastSuspendReason()}`}
          </Text>
          <Text testID="fixture-muted-state" class="text-xs text-muted-foreground">
            {`muted=${lastMuted()}`}
          </Text>
          <Text testID="fixture-meter-bound" class="text-xs text-muted-foreground">
            {`meterBound=${meterBound()}`}
          </Text>
          <Text testID="fixture-keep-awake" class="text-xs text-muted-foreground">
            {`keepAwake=${String(voiceSessionStore.keepAwakeActive())}`}
          </Text>
          <Text testID="fixture-focus-restored" class="text-xs text-muted-foreground tabular-nums">
            {`focusRestored=${focusRestoredCount()}`}
          </Text>
          <Text testID="fixture-settings-jumps" class="text-xs text-muted-foreground tabular-nums">
            {`settingsJumps=${settingsJumpCount()}`}
          </Text>
          <Text testID="fixture-timeline-jump" class="text-xs text-muted-foreground">
            {`timelineJump=${timelineJumpTarget()}`}
          </Text>
          <Text testID="fixture-sync-count" class="text-xs text-muted-foreground tabular-nums">
            {`syncCount=${syncedEntries().length}`}
          </Text>
        </View>
      </Surface>

      {platform.desktop ? (
        <DesktopRealtimeVoiceHost store={voiceSessionStore} />
      ) : (
        <MobileSheetStack />
      )}

      {() =>
        voiceSessionStore.isActive() ? (
          <View testID="fixture-inline-voice-overlay-wrap" class="w-full max-w-xl">
            <RealtimeVoiceOverlay
              store={voiceSessionStore}
              testID="fixture-realtime-voice-overlay"
            />
          </View>
        ) : null
      }
    </View>
  );
}

mount(() => {
  if (platform.desktop) {
    return (
      <Window id="main" title="Realtime Voice Fixture">
        {FixtureApp}
      </Window>
    );
  }
  return <FixtureApp />;
});

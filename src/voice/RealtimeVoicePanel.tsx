import {
  cleanup,
  effect,
  fontScale,
  lifecycle,
  platform,
  Text,
  View,
  type JSX,
} from "nsh";
import { t } from "nsh/i18n";
import { commandBus } from "../actions";
import {
  Badge,
  Button,
  currentDensity,
  Icon,
  IconButton,
  scaledMinRowHeight,
  Separator,
  StatusPill,
  Surface,
  type StatusPillTone,
} from "../ui";
import { playThinkingCue } from "./thinkingCue";
import { VoiceLevelBars } from "./VoiceLevelBars";
import {
  voiceSessionStore,
  type VoiceSessionStore,
  type VoiceUiState,
} from "./voiceSessionStore";

export interface RealtimeVoicePanelProps {
  /** Backing voice session store (defaults to shared `voiceSessionStore`). */
  store?: VoiceSessionStore;
  /** Visual container mode: desktop floating card, desktop docked strip, or mobile `Sheet`. */
  variant?: "floating" | "docked" | "sheet";
  /** Optional reduced-motion override for deterministic previews/tests. */
  reducedMotion?: boolean;
  /** Optional override for navigating to Settings Speech section. */
  onOpenSpeechSettings?: () => void;
  /** Optional override for jumping to the linked Agent session Timeline. */
  onOpenTimeline?: () => void;
  /** Optional override invoked when the user presses Close. */
  onClose?: () => void;
  /** Optional stable test identifier. */
  testID?: string;
}

function resolveStatusTone(state: VoiceUiState): StatusPillTone {
  switch (state) {
    case "listening":
      return "success";
    case "thinking":
    case "connecting":
      return "warning";
    case "speaking":
      return "info";
    case "interrupted":
    case "error":
      return "destructive";
    case "suspended":
    case "idle":
    default:
      return "muted";
  }
}

function resolveStatusLabel(state: VoiceUiState): string {
  switch (state) {
    case "connecting":
      return t("voice.realtime.states.connecting");
    case "listening":
      return t("voice.realtime.states.listening");
    case "thinking":
      return t("voice.realtime.states.thinking");
    case "speaking":
      return t("voice.realtime.states.speaking");
    case "interrupted":
      return t("voice.realtime.states.interrupted");
    case "suspended":
      return t("voice.realtime.states.suspended");
    case "error":
      return t("voice.realtime.states.error");
    case "idle":
    default:
      return t("voice.realtime.states.idle");
  }
}

function resolveSuspendReasonCopy(reason: string | null): string {
  switch (reason) {
    case "app_background":
      return t("voice.realtime.suspended.app_background");
    case "app_inactive":
      return t("voice.realtime.suspended.app_inactive");
    case "panel_closed":
      return t("voice.realtime.suspended.panel_closed");
    case "sheet_closed":
      return t("voice.realtime.suspended.sheet_closed");
    case "host_disconnected":
      return t("voice.realtime.suspended.host_disconnected");
    case "user_ended":
      return t("voice.realtime.suspended.user_ended");
    default:
      return t("voice.realtime.suspended.default");
  }
}

/**
 * Cross-platform Realtime Voice control surface composed exclusively from `src/ui/` controls:
 * - Desktop: floating corner panel or docked strip with Float/Dock toggle
 * - Mobile: rendered inside the app's single global `Sheet` stack (`>= 44pt` iOS / `>= 48dp` Android targets)
 * - Guided error cards for `voice_mode_disabled` & `missing_local_models` linking directly to Settings
 * - Live state badge, native `VoiceLevelBars`, Barge-in indicator + explicit Interrupt button,
 *   Mute/Unmute, End, and bidirectional **Agent session** Timeline excerpts + jump button.
 */
export function RealtimeVoicePanel(props: RealtimeVoicePanelProps): JSX.Element {
  const store = () => props.store ?? voiceSessionStore;
  const variant = () => props.variant ?? (platform.desktop ? store().dockMode() : "sheet");
  const isSheet = () => variant() === "sheet";
  const isDocked = () => variant() === "docked";
  const density = () => currentDensity();
  const minTarget = () =>
    scaledMinRowHeight(density().minTouchTarget, fontScale());
  const controlSize = () => (isSheet() ? "md" : "sm");

  const handleClose = () => {
    if (props.onClose) {
      props.onClose();
    } else {
      void store().closePanel(isSheet() ? "sheet_closed" : "panel_closed");
    }
  };

  const handleOpenSettings = () => {
    if (props.onOpenSpeechSettings) {
      props.onOpenSpeechSettings();
    } else {
      store().openSpeechSettings();
    }
  };

  const handleOpenTimeline = () => {
    if (props.onOpenTimeline) {
      props.onOpenTimeline();
    } else {
      store().jumpToTimeline();
    }
  };

  const renderGuidedErrorCard = (code: string | null) => {
    const isDisabled = code === "voice_mode_disabled";
    const isMissingModels = code === "missing_local_models";
    const isPermission = code === "permission_denied";

    const title = isDisabled
      ? t("voice.realtime.disabled.title")
      : isMissingModels
        ? t("voice.realtime.missingModels.title")
        : t("voice.realtime.errors.genericTitle");

    const description = isDisabled
      ? t("voice.realtime.disabled.desc")
      : isMissingModels
        ? t("voice.realtime.missingModels.desc")
        : isPermission
          ? t("voice.realtime.errors.permissionDenied")
          : (store().errorMessage() ?? t("voice.realtime.errors.genericDesc"));

    return (
      <Surface
        testID={
          isDisabled
            ? "voice-guided-disabled-card"
            : isMissingModels
              ? "voice-guided-missing-models-card"
              : "voice-error-card"
        }
        variant="muted"
        class="gap-3 p-3"
      >
        <View class="flex-row items-start gap-2">
          <Icon name="alert-triangle" size="sm" tone="warning" />
          <View class="min-w-0 flex-1 gap-1">
            <Text role="header" class="text-sm font-semibold text-foreground">
              {title}
            </Text>
            <Text class="text-xs text-muted-foreground">{description}</Text>
          </View>
        </View>
        <View class="flex-row flex-wrap items-center gap-2">
          <Button
            testID="voice-open-settings-btn"
            variant="primary"
            size={controlSize()}
            onPress={handleOpenSettings}
          >
            {t("voice.realtime.openSettingsAction")}
          </Button>
          <Button
            testID="voice-retry-btn"
            variant="outline"
            size={controlSize()}
            onPress={() => void store().startSession()}
          >
            {t("voice.realtime.resumeAction")}
          </Button>
        </View>
      </Surface>
    );
  };

  const renderSuspendedCard = () => (
    <Surface testID="voice-suspended-card" variant="muted" class="gap-2.5 p-3">
      <View class="flex-row items-start gap-2">
        <Icon name="info" size="sm" tone="muted-foreground" />
        <View class="min-w-0 flex-1 gap-1">
          <Text role="header" class="text-sm font-semibold text-foreground">
            {t("voice.realtime.suspended.title")}
          </Text>
          <Text testID="voice-suspended-reason" class="text-xs text-muted-foreground">
            {resolveSuspendReasonCopy(store().suspendReason())}
          </Text>
        </View>
      </View>
      <View class="flex-row flex-wrap items-center gap-2">
        <Button
          testID="voice-resume-btn"
          variant="primary"
          size={controlSize()}
          onPress={() => void store().startSession()}
        >
          {t("voice.realtime.resumeAction")}
        </Button>
        <Button
          testID="voice-suspended-close-btn"
          variant="ghost"
          size={controlSize()}
          onPress={handleClose}
        >
          {t("voice.realtime.closeA11y")}
        </Button>
      </View>
    </Surface>
  );

  const renderBody = () => {
    const s = store().state();
    const code = store().errorCode();
    if (s === "error" || code === "voice_mode_disabled" || code === "missing_local_models") {
      return renderGuidedErrorCard(code);
    }
    if (s === "suspended") {
      return renderSuspendedCard();
    }

    const canInterrupt = s === "speaking" || s === "thinking" || s === "listening";
    const transcript = store().transcriptExcerpt();
    const assistant = store().assistantExcerpt();

    return (
      <View class="gap-3">
        {/* Level meter + KeepAwake / Barge-in meta row */}
        <View
          class={
            isDocked()
              ? "flex-row flex-wrap items-center justify-between gap-3"
              : "flex-col gap-2"
          }
        >
          <View class="flex-row flex-wrap items-center justify-between gap-2">
            <VoiceLevelBars
              state={s}
              muted={store().muted()}
              startedAtMs={store().startedAtMs()}
              bindMeter={(anim) => store().bindLevelMeter(anim)}
              reducedMotion={props.reducedMotion}
            />
            <View class="flex-row flex-wrap items-center gap-1.5">
              {() =>
                store().keepAwakeActive() ? (
                  <Badge
                    testID="voice-keep-awake-badge"
                    variant="secondary"
                    size="sm"
                  >
                    {t("voice.realtime.keepAwakeActive")}
                  </Badge>
                ) : null
              }
              {() =>
                store().muted() ? (
                  <Badge testID="voice-muted-badge" variant="outline" size="sm">
                    {t("voice.realtime.mutedBadge")}
                  </Badge>
                ) : null
              }
              {() =>
                store().bargeInCount() > 0 || s === "interrupted" ? (
                  <StatusPill
                    testID="voice-barge-in-indicator"
                    size="sm"
                    tone="destructive"
                    dot
                  >
                    {t("voice.realtime.bargeInCount", { count: store().bargeInCount() })}
                  </StatusPill>
                ) : null
              }
            </View>
          </View>

          {() =>
            s === "interrupted" ? (
              <Text
                testID="voice-barge-in-banner"
                role="status"
                class="text-xs font-medium text-destructive"
              >
                {store().lastBargeInReason() === "vad"
                  ? t("voice.realtime.bargeInDetected")
                  : t("voice.realtime.bargeInManual")}
              </Text>
            ) : null
          }
        </View>

        {/* Synced transcript & assistant excerpt */}
        <Surface
          testID="voice-timeline-sync-card"
          variant="muted"
          class={isDocked() ? "flex-row gap-3 p-2.5" : "gap-2 p-3"}
        >
          <View class="min-w-0 flex-1 gap-0.5">
            <Text class="text-xs font-medium text-muted-foreground">
              {t("voice.realtime.transcriptHeading")}
            </Text>
            <Text
              testID="voice-transcript-excerpt"
              class={transcript ? "text-xs text-foreground" : "text-xs text-muted-foreground"}
            >
              {transcript || t("voice.realtime.transcriptEmpty")}
            </Text>
          </View>
          {isDocked() ? null : <Separator />}
          <View class="min-w-0 flex-1 gap-0.5">
            <Text class="text-xs font-medium text-muted-foreground">
              {t("voice.realtime.assistantHeading")}
            </Text>
            <Text
              testID="voice-assistant-excerpt"
              class={assistant ? "text-xs text-foreground" : "text-xs text-muted-foreground"}
            >
              {assistant || t("voice.realtime.assistantEmpty")}
            </Text>
          </View>
        </Surface>

        {/* Primary controls row (touch targets >= 44pt iOS / >= 48dp Android on mobile Sheet) */}
        <View class="flex-row flex-wrap items-center justify-between gap-2">
          <View class="flex-row flex-wrap items-center gap-2">
            {() =>
              s === "idle" ? (
                <Button
                  testID="voice-start-btn"
                  variant="primary"
                  size={controlSize()}
                  onPress={() => void store().startSession()}
                >
                  <View class="flex-row items-center gap-1.5">
                    <Icon name="audio-lines" size="sm" tone="primary-foreground" />
                    <Text class="text-xs font-medium text-primary-foreground">
                      {t("voice.realtime.startAction")}
                    </Text>
                  </View>
                </Button>
              ) : (
                <>
                  <Button
                    testID="voice-mute-btn"
                    variant={store().muted() ? "secondary" : "outline"}
                    size={controlSize()}
                    selected={store().muted()}
                    accessibilityLabel={
                      store().muted()
                        ? t("voice.realtime.unmuteA11y")
                        : t("voice.realtime.muteA11y")
                    }
                    onPress={() => store().toggleMute()}
                  >
                    <View class="flex-row items-center gap-1.5">
                      <Icon
                        name={store().muted() ? "volume-x" : "volume-2"}
                        size="sm"
                        tone={store().muted() ? "secondary-foreground" : "foreground"}
                      />
                      <Text
                        class={
                          store().muted()
                            ? "text-xs font-medium text-secondary-foreground"
                            : "text-xs font-medium text-foreground"
                        }
                      >
                        {store().muted()
                          ? t("voice.realtime.unmuteAction")
                          : t("voice.realtime.muteAction")}
                      </Text>
                    </View>
                  </Button>

                  <Button
                    testID="voice-interrupt-btn"
                    variant="outline"
                    size={controlSize()}
                    disabled={!canInterrupt}
                    accessibilityLabel={t("voice.realtime.interruptA11y")}
                    onPress={() => void store().interruptTurn()}
                  >
                    {t("voice.realtime.interruptAction")}
                  </Button>

                  <Button
                    testID="voice-end-btn"
                    variant="destructive"
                    size={controlSize()}
                    accessibilityLabel={t("voice.realtime.endA11y")}
                    onPress={() => {
                      void store()
                        .endSession("user_ended")
                        .then(() => {
                          props.onClose?.();
                        });
                    }}
                  >
                    <View class="flex-row items-center gap-1.5">
                      <Icon name="phone-off" size="sm" tone="primary-foreground" />
                      <Text class="text-xs font-medium text-primary-foreground">
                        {t("voice.realtime.endAction")}
                      </Text>
                    </View>
                  </Button>
                </>
              )
            }
          </View>

          <Button
            testID="voice-open-timeline-btn"
            variant="ghost"
            size={controlSize()}
            accessibilityLabel={t("voice.realtime.openTimelineA11y")}
            onPress={handleOpenTimeline}
          >
            <View class="flex-row items-center gap-1.5">
              <Icon name="external-link" size="sm" tone="foreground" />
              <Text class="text-xs font-medium text-foreground">
                {t("voice.realtime.openTimelineAction")}
              </Text>
            </View>
          </Button>
        </View>
      </View>
    );
  };

  const containerClass = () => {
    if (isSheet()) {
      return "gap-3 px-4 pb-6 pt-2";
    }
    if (isDocked()) {
      return "gap-2 border-t border-border bg-card px-4 py-2.5";
    }
    return "w-80 gap-3 rounded-(--radius) border border-border bg-popover p-3 text-popover-foreground shadow-lg";
  };

  return (
    <View
      testID={props.testID ?? "realtime-voice-panel"}
      role="region"
      accessibilityLabel={t("voice.realtime.panelA11y")}
      class={containerClass()}
    >
      {/* Header row with live status badge + Desktop dock/float toggle + Close */}
      <View
        class="flex-row items-center justify-between gap-2"
        style={{ minHeight: isSheet() ? minTarget() : undefined }}
      >
        <View class="min-w-0 flex-1 flex-row flex-wrap items-center gap-2">
          <Icon name="audio-lines" size="sm" tone="primary" />
          <Text role="header" class="text-sm font-semibold text-foreground">
            {t("voice.realtime.title")}
          </Text>
          {() => (
            <StatusPill
              testID="voice-state-badge"
              size="sm"
              tone={resolveStatusTone(store().state())}
              dot
            >
              {resolveStatusLabel(store().state())}
            </StatusPill>
          )}
        </View>

        <View class="flex-row items-center gap-1">
          {() =>
            isSheet() ? null : (
              <Button
                testID="voice-dock-toggle-btn"
                variant="ghost"
                size="sm"
                accessibilityLabel={
                  isDocked()
                    ? t("voice.realtime.floatA11y")
                    : t("voice.realtime.dockA11y")
                }
                onPress={() => store().toggleDockMode()}
              >
                {isDocked()
                  ? t("voice.realtime.floatAction")
                  : t("voice.realtime.dockAction")}
              </Button>
            )
          }
          <IconButton
            testID="voice-panel-close-btn"
            icon="x"
            size={controlSize()}
            variant="ghost"
            accessibilityLabel={t("voice.realtime.closeA11y")}
            onPress={handleClose}
          />
        </View>
      </View>

      {renderBody}
    </View>
  );
}

export interface DesktopRealtimeVoiceHostProps {
  /** Voice session store (defaults to shared `voiceSessionStore`). */
  store?: VoiceSessionStore;
  /** Render only when matching `"floating"` or `"docked"` slot (optional). */
  slot?: "floating" | "docked";
  /** Optional reduced-motion override. */
  reducedMotion?: boolean;
  /** Optional Settings Speech navigation callback. */
  onOpenSpeechSettings?: () => void;
  /** Optional Timeline jump callback. */
  onOpenTimeline?: () => void;
}

/**
 * Desktop host mounting [`RealtimeVoicePanel`] in either the floating bottom-right
 * overlay slot or the inline docked workspace slot, registering Escape dismissal
 * with the global `commandBus` overlay stack, and observing `lifecycle()` changes
 * to suspend active sessions immediately when backgrounded/inactive.
 */
export function DesktopRealtimeVoiceHost(
  props: DesktopRealtimeVoiceHostProps,
): JSX.Element {
  const store = () => props.store ?? voiceSessionStore;
  let lastVoiceState: VoiceUiState = "idle";

  effect(() => {
    const nextState = store().state();
    if (nextState === "thinking" && lastVoiceState !== "thinking") {
      void playThinkingCue();
    }
    lastVoiceState = nextState;
  });

  // Observe NSH lifecycle() to suspend mic/audio-focus/KeepAwake on background/inactive.
  effect(() => {
    const state = lifecycle();
    if (state === "background" || state === "inactive") {
      let alive = true;
      queueMicrotask(() => {
        if (alive) void store().handleLifecycleChange(state);
      });
      cleanup(() => {
        alive = false;
      });
    }
  });

  // Register Escape handling while panel is open (only from the primary mount without `slot` or matching slot).
  effect(() => {
    const open = store().panelOpen();
    if (!open) return;
    if (props.slot && store().dockMode() !== props.slot) return;
    let alive = true;
    let popOverlay: (() => void) | null = null;
    let unbindKeymap: (() => void) | null = null;
    queueMicrotask(() => {
      if (!alive) return;
      unbindKeymap = commandBus.bindKeymap();
      popOverlay = commandBus.pushOverlay({
        id: "realtime-voice-panel",
        dismiss: () => {
          void store().closePanel("panel_closed");
        },
      });
    });
    cleanup(() => {
      alive = false;
      popOverlay?.();
      unbindKeymap?.();
    });
  });

  return (
    <>
      {() => {
        if (!store().panelOpen()) return null;
        const mode = store().dockMode();
        if (props.slot && props.slot !== mode) return null;
        if (mode === "floating") {
          return (
            <View
              testID="realtime-voice-floating-host"
              style={{
                position: "absolute",
                right: 16,
                bottom: 16,
                zIndex: 40,
              }}
            >
              <RealtimeVoicePanel
                store={store()}
                variant="floating"
                reducedMotion={props.reducedMotion}
                onOpenSpeechSettings={props.onOpenSpeechSettings}
                onOpenTimeline={props.onOpenTimeline}
              />
            </View>
          );
        }
        return (
          <View testID="realtime-voice-docked-host">
            <RealtimeVoicePanel
              store={store()}
              variant="docked"
              reducedMotion={props.reducedMotion}
              onOpenSpeechSettings={props.onOpenSpeechSettings}
              onOpenTimeline={props.onOpenTimeline}
            />
          </View>
        );
      }}
    </>
  );
}

export interface RealtimeVoiceOverlayProps {
  /** Backing voice session store (defaults to shared `voiceSessionStore`). */
  store?: VoiceSessionStore;
  /** Optional override for muted state (defaults to `store().muted()`). */
  muted?: boolean;
  /** True while starting/stopping voice mode. */
  switching?: boolean;
  /** Optional reduced-motion override for previews/tests. */
  reducedMotion?: boolean;
  /** Optional mute toggle callback (defaults to `store().toggleMute()`). */
  onToggleMute?: () => void;
  /** Optional stop callback (defaults to `store().endSession("user_ended")`). */
  onStop?: () => void;
  /** Optional stable test identifier. */
  testID?: string;
}

/**
 * Paseo-aligned compact inline `RealtimeVoiceOverlay` replacing the composer footer
 * while Realtime Voice is active for the current Agent session:
 * - Centered horizontal 3-bar `VolumeMeter` (`VoiceLevelBars` `"threeBar"` variant) + thinking/speaking cue
 * - Mute circle button (`mic` on `bg-surface-0 border-border` -> `mic-off` on `bg-destructive` when muted)
 * - Solid red Stop circle button (`square` in `primary-foreground` on `bg-status-danger`)
 */
export function RealtimeVoiceOverlay(props: RealtimeVoiceOverlayProps): JSX.Element {
  const store = () => props.store ?? voiceSessionStore;
  const isMuted = () => props.muted ?? store().muted();
  const isSwitching = () => Boolean(props.switching);
  const btnSizeClass = platform.desktop ? "size-9 rounded-full px-0" : "size-11 rounded-full px-0";

  let prevVoiceState: VoiceUiState = "idle";
  effect(() => {
    const nextState = store().state();
    if (nextState === "thinking" && prevVoiceState !== "thinking") {
      void playThinkingCue();
    }
    prevVoiceState = nextState;
  });

  return (
    <View
      testID={props.testID ?? "realtime-voice-overlay"}
      role="region"
      accessibilityLabel={t("voice.realtime.panelA11y")}
      class="w-full flex-row items-center justify-between rounded-2xl border border-border bg-surface-1 px-4 py-3"
      style={{ minHeight: platform.desktop ? 88 : 96 }}
    >
      <View class="min-w-0 flex-1 flex-row items-center justify-center gap-3">
        <VoiceLevelBars
          variant="threeBar"
          showTimer={false}
          state={store().state()}
          muted={isMuted()}
          startedAtMs={store().startedAtMs()}
          bindMeter={(anim) => store().bindLevelMeter(anim)}
          reducedMotion={props.reducedMotion}
        />
        {() => {
          const s = store().state();
          if (s === "thinking" || s === "connecting" || s === "interrupted") {
            return (
              <StatusPill
                testID="voice-overlay-state-pill"
                size="sm"
                tone={resolveStatusTone(s)}
                dot
              >
                {resolveStatusLabel(s)}
              </StatusPill>
            );
          }
          return null;
        }}
      </View>

      <View class="flex-row items-center gap-2">
        <Button
          testID="voice-overlay-mute-btn"
          variant={isMuted() ? "destructive" : "outline"}
          size={platform.desktop ? "sm" : "md"}
          disabled={isSwitching()}
          selected={isMuted()}
          class={
            isMuted()
              ? `${btnSizeClass} bg-destructive`
              : `${btnSizeClass} border-border bg-surface-0 hover:bg-surface-2`
          }
          accessibilityLabel={
            isMuted()
              ? t("realtimeVoice.actions.unmute")
              : t("realtimeVoice.actions.mute")
          }
          onPress={() => {
            if (props.onToggleMute) {
              props.onToggleMute();
            } else {
              store().toggleMute();
            }
          }}
        >
          <Icon
            name={isMuted() ? "mic-off" : "mic"}
            size="md"
            tone={isMuted() ? "primary-foreground" : "foreground"}
          />
        </Button>

        <Button
          testID="voice-overlay-stop-btn"
          variant="destructive"
          size={platform.desktop ? "sm" : "md"}
          disabled={isSwitching()}
          class={`${btnSizeClass} bg-status-danger`}
          accessibilityLabel={t("realtimeVoice.actions.stop")}
          onPress={() => {
            if (props.onStop) {
              props.onStop();
            } else {
              void store().endSession("user_ended");
            }
          }}
        >
          {() =>
            isSwitching() ? (
              <Icon name="loader" size="md" tone="primary-foreground" />
            ) : (
              <Icon name="square" size="sm" tone="primary-foreground" />
            )
          }
        </Button>
      </View>
    </View>
  );
}

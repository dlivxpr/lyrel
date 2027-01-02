import {
  cleanup,
  createAnimatedValue,
  effect,
  platform,
  reduceMotion,
  signal,
  Text,
  View,
  type JSX,
} from "nsh";
import { t } from "nsh/i18n";
import {
  Badge,
  Button,
  Icon,
  Surface,
  Toggle,
  ToggleGroup,
  type IconName,
} from "../ui";
import { AudioLevelMeter } from "./AudioLevelMeter";
import {
  createDictationController,
  type DictationAdapter,
  type DictationMode,
  type DictationPromptContext,
} from "./dictationStore";

/** Props for the Composer toolbar [`DictationControl`] component. */
export interface DictationControlProps {
  /** Transport/audio adapter (use `createHostApiDictationAdapter` in production). */
  adapter: DictationAdapter;
  onToggleReady?: (toggle: () => void) => void | (() => void);
  /** Collects active Workspace, file, and domain terms for `transcriptionPrompt`. */
  getPromptContext?: () => DictationPromptContext | undefined;
  /** Invoked on `dictation_stream_final` (never called after cancel). */
  onFinalText: (text: string) => void;
  /** Optional submit action that sends the inserted transcript immediately. */
  onFinalAndSend?: (text: string) => void | Promise<void>;
  /** Disables starting dictation (e.g. disconnected host or sending turn). */
  disabled?: boolean;
  /** Initial gesture mode preference (`"toggle"` or `"pushToTalk"`). */
  initialMode?: DictationMode;
  /** Compact inline Paseo mode: renders only the single Mic icon button until active, then renders Paseo's accent overlay bar. */
  compact?: boolean;
  /** Optional callback notifying parent (`RichComposer`) when the full-width compact DictationOverlay replaces the composer box. */
  onOverlayActiveChange?: (active: boolean) => void;
  /** Optional override for `platform.desktop` density sizing. */
  forceDesktop?: boolean;
  /** Optional override for system `reduceMotion()`. */
  reducedMotion?: boolean;
  /** Optional stable test identifier for the control root. */
  testID?: string;
}

/**
 * Composer toolbar **Dictation** control with toggle and push-to-talk modes,
 * full `idle -> requesting_permission -> recording -> finalizing -> idle | error`
 * state feedback, native `AnimatedValue` level meter (with Reduced Motion static
 * dot + `tabular-nums` timer fallback), streaming partial preview, cancel, retry
 * preserving committed segments, and permission-denied / mobile `AppSettings.open`
 * guidance.
 *
 * Strictly obeys `src/ui/` red lines: zero direct `nsh/base` imports, zero raw
 * color values, Lucide icons exclusively via [`Icon`].
 */
export function DictationControl(props: DictationControlProps): JSX.Element {
  const isDesktop = () => props.forceDesktop ?? platform.desktop;
  const controlSize = () => (isDesktop() ? "sm" : "md");
  const isReduced = () => props.reducedMotion ?? reduceMotion();

  const levelAnim = createAnimatedValue(0);
  const finalAction = signal<"insert" | "send">("insert");
  const controller = createDictationController({
    adapter: props.adapter,
    initialMode: props.initialMode,
    getPromptContext: props.getPromptContext,
    onFinalText: (text) => {
      props.onFinalText(text);
      if (finalAction() === "send") void props.onFinalAndSend?.(text);
      finalAction.set("insert");
    },
  });
  controller.bindLevelMeter(levelAnim);

  let overlayDisposed = false;
  let lastOverlayActive: boolean | null = null;
  effect(() => {
    cleanup(() => {
      overlayDisposed = true;
      controller.dispose();
    });
  });

  effect(() => props.onToggleReady?.(() => {
    if (!props.disabled || controller.phase() === "recording") controller.handlePress();
  }));

  effect(() => {
    if (!props.compact || !props.onOverlayActiveChange) return;
    const isActive =
      controller.phase() !== "idle" || controller.committedSegments().length > 0;
    if (isActive === lastOverlayActive) return;
    lastOverlayActive = isActive;
    const notify = props.onOverlayActiveChange;
    queueMicrotask(() => {
      if (!overlayDisposed) notify(isActive);
    });
  });

  const micLabel = (): string => {
    const phase = controller.phase();
    const mode = controller.mode();
    if (phase === "recording") {
      return mode === "pushToTalk"
        ? t("voice.dictation.releaseLabel")
        : t("voice.dictation.stopLabel");
    }
    if (phase === "requesting_permission") {
      return t("voice.dictation.statusRequestingPermission");
    }
    if (phase === "finalizing") {
      return t("voice.dictation.statusFinalizing");
    }
    return mode === "pushToTalk"
      ? t("voice.dictation.holdLabel")
      : t("voice.dictation.startLabel");
  };

  const micIcon = (): IconName => {
    const phase = controller.phase();
    if (phase === "recording") return "square";
    if (phase === "error" && controller.permissionDenied()) return "mic-off";
    return "mic";
  };

  const micVariant = () => {
    const phase = controller.phase();
    if (phase === "recording") return "destructive" as const;
    if (phase === "error") return "outline" as const;
    return "ghost" as const;
  };

  const statusText = (): string => {
    switch (controller.phase()) {
      case "requesting_permission":
        return t("voice.dictation.statusRequestingPermission");
      case "recording":
        return t("voice.dictation.statusRecording");
      case "finalizing":
        return t("voice.dictation.statusFinalizing");
      case "empty":
        return controller.emptyReason() === "no-audio"
          ? t("message.dictation.empty.noAudio")
          : t("message.dictation.empty.noTranscript");
      case "error":
        return t("voice.dictation.statusError");
      default:
        return "";
    }
  };

  const emptyLabel = (): string =>
    controller.emptyReason() === "no-audio"
      ? t("message.dictation.empty.noAudio")
      : t("message.dictation.empty.noTranscript");

  const isBusy = () => {
    const phase = controller.phase();
    return phase === "requesting_permission" || phase === "finalizing";
  };

  return (
    <View
      testID={props.testID ?? "dictation-control"}
      class={props.compact ? "min-w-0 flex-col gap-1.5" : "w-full min-w-0 flex-col gap-1.5"}
    >
      {/* Inline toolbar triggers: mic button (hidden when compact overlay is active) */}
      {() => {
        const overlayTakesComposer =
          Boolean(props.compact) &&
          (controller.phase() !== "idle" || controller.committedSegments().length > 0);
        if (overlayTakesComposer) return null;
        return (
          <View class="flex-row flex-wrap items-center gap-1">
            <Button
              testID="dictation-mic-btn"
              variant={micVariant()}
              size={controlSize()}
              selected={controller.phase() === "recording"}
              loading={isBusy()}
              disabled={
                Boolean(props.disabled) &&
                controller.phase() === "idle"
              }
              accessibilityLabel={micLabel()}
              accessibilityState={{
                busy: isBusy(),
                selected: controller.phase() === "recording",
              }}
              reducedMotion={props.reducedMotion}
              onPress={() => {
                finalAction.set("insert");
                controller.handlePress();
              }}
              onPressDown={() => controller.handlePressDown()}
              onPressUp={() => controller.handlePressUp()}
              class={
                props.compact
                  ? "size-7 rounded-full px-0"
                  : isDesktop()
                    ? "min-w-7 px-1.5"
                    : platform.os === "android"
                      ? "min-w-12 px-2.5"
                      : "min-w-11 px-2.5"
              }
            >
              {() =>
                isBusy() ? null : (
                  <Icon
                    name={micIcon()}
                    size={isDesktop() ? "sm" : "md"}
                    tone={
                      controller.phase() === "recording"
                        ? "primary-foreground"
                        : controller.phase() === "error" && controller.permissionDenied()
                          ? "destructive"
                          : props.compact
                            ? "muted-foreground"
                            : "foreground"
                    }
                  />
                )
              }
            </Button>

            {!props.compact ? (
              <ToggleGroup
                testID="dictation-mode-toggle"
                size={controlSize()}
                value={controller.mode()}
                onChange={(evt) => {
                  if (evt.value === "toggle" || evt.value === "pushToTalk") {
                    controller.setMode(evt.value);
                  }
                }}
              >
                <Toggle
                  testID="dictation-mode-toggle-btn"
                  value="toggle"
                  accessibilityLabel={`${t("voice.dictation.modeGroupLabel")}: ${t("voice.dictation.modeToggle")}`}
                  reducedMotion={props.reducedMotion}
                >
                  {t("voice.dictation.modeToggle")}
                </Toggle>
                <Toggle
                  testID="dictation-mode-ptt-btn"
                  value="pushToTalk"
                  accessibilityLabel={`${t("voice.dictation.modeGroupLabel")}: ${t("voice.dictation.modePushToTalk")}`}
                  reducedMotion={props.reducedMotion}
                >
                  {t("voice.dictation.modePushToTalk")}
                </Toggle>
              </ToggleGroup>
            ) : null}
          </View>
        );
      }}

      {/* Active recording / finalizing / permission / error strip */}
      {() => {
        const isVisible =
          controller.phase() !== "idle" || controller.committedSegments().length > 0;
        if (!isVisible) return null;

        // Paseo compact DictationOverlay bar: full-width brand-accent bar replacing the composer box.
        if (props.compact) {
          const p = controller.phase();
          const btnSizeClass = isDesktop() ? "size-9 rounded-full px-0" : "size-11 rounded-full px-0";
          return (
            <View
              testID="dictation-status-panel"
              class="w-full gap-1.5"
            >
              <View
                class="w-full flex-row items-center justify-between rounded-2xl bg-brand-accent px-4 py-3"
                style={{ minHeight: isDesktop() ? 88 : 96 }}
              >
                <Button
                  testID="dictation-cancel-btn"
                  variant="ghost"
                  size={controlSize()}
                  class={`${btnSizeClass} bg-background/15 hover:bg-background/25`}
                  accessibilityLabel={
                    p === "error" || p === "empty"
                      ? t("message.dictation.discard")
                      : t("message.dictation.cancel")
                  }
                  onPress={() => {
                    if (p === "empty") {
                      controller.dismissEmpty();
                    } else {
                      void controller.cancel();
                    }
                  }}
                >
                  <Icon name="x" size="md" tone="primary-foreground" />
                </Button>

                <View class="min-w-0 flex-1 items-center justify-center px-2">
                  {p === "empty" ? (
                    <Text
                      testID="dictation-empty-guidance"
                      role="status"
                      class="text-sm font-medium text-primary-foreground"
                    >
                      {emptyLabel()}
                    </Text>
                  ) : (
                    <AudioLevelMeter
                      variant="threeBar"
                      tone="on-accent"
                      active={p === "recording"}
                      elapsedMs={controller.elapsedMs()}
                      levelAnim={levelAnim}
                      reducedMotion={isReduced()}
                    />
                  )}
                </View>

                <View class="flex-row items-center justify-end gap-2">
                  {p === "recording" ? (
                    <>
                      <Button
                        testID="dictation-insert-btn"
                        variant="ghost"
                        size={controlSize()}
                        class={`${btnSizeClass} bg-primary-foreground/25 hover:bg-primary-foreground/35`}
                        accessibilityLabel={t("message.dictation.insert")}
                        onPress={() => {
                          finalAction.set("insert");
                          void controller.finish();
                        }}
                      >
                        <Icon name="pencil" size="md" tone="primary-foreground" />
                      </Button>
                      {props.onFinalAndSend ? (
                        <Button
                          testID="dictation-insert-send-btn"
                          variant="ghost"
                          size={controlSize()}
                          class={`${btnSizeClass} bg-primary-foreground hover:opacity-90`}
                          accessibilityLabel={t("message.dictation.insertAndSend")}
                          onPress={() => {
                            finalAction.set("send");
                            void controller.finish();
                          }}
                        >
                          <Icon name="arrow-up" size="md" tone="brand-accent" />
                        </Button>
                      ) : null}
                    </>
                  ) : p === "error" || p === "empty" ? (
                    <Button
                      testID="dictation-retry-btn"
                      variant="ghost"
                      size={controlSize()}
                      class={`${btnSizeClass} bg-primary-foreground hover:opacity-90`}
                      accessibilityLabel={t("message.dictation.retry")}
                      onPress={() => void controller.retry()}
                    >
                      <Icon name="rotate-ccw" size="md" tone="brand-accent" />
                    </Button>
                  ) : (
                    <View class={`${btnSizeClass} items-center justify-center`}>
                      <Icon name="loader" size="md" tone="primary-foreground" />
                    </View>
                  )}
                </View>
              </View>

              {p === "error" && controller.errorInfo() ? (
                <Text
                  testID="dictation-error-guidance"
                  role="alert"
                  class="text-right text-xs text-destructive"
                >
                  {controller.permissionDenied()
                    ? t("voice.dictation.permissionDeniedTitle")
                    : controller.errorInfo()!.message}
                </Text>
              ) : null}
            </View>
          );
        }

        return (
          <Surface
            testID="dictation-status-panel"
            variant={controller.phase() === "error" ? "default" : "muted"}
            bordered
            class={
              controller.phase() === "error"
                ? "w-full min-w-0 gap-1.5 border-destructive/50 bg-destructive/10 px-2.5 py-2"
                : "w-full min-w-0 gap-1.5 px-2.5 py-1.5"
            }
          >
            <View class="flex-row flex-wrap items-center justify-between gap-2">
              <View class="flex-row flex-wrap items-center gap-2">
                <Badge
                  testID="dictation-phase-badge"
                  variant={
                    controller.phase() === "recording" || controller.phase() === "error"
                      ? "destructive"
                      : controller.phase() === "empty"
                        ? "warning"
                        : "info"
                  }
                  size="sm"
                >
                  {() => statusText()}
                </Badge>

                {() => {
                  const p = controller.phase();
                  if (p !== "recording" && p !== "finalizing") return null;
                  return (
                    <AudioLevelMeter
                      active={p === "recording"}
                      elapsedMs={controller.elapsedMs()}
                      levelAnim={levelAnim}
                      reducedMotion={isReduced()}
                    />
                  );
                }}
              </View>

              <View class="flex-row flex-wrap items-center gap-1">
                {() =>
                  controller.phase() === "error" || controller.phase() === "empty" ? (
                    <Button
                      testID="dictation-retry-btn"
                      variant="secondary"
                      size={controlSize()}
                      accessibilityLabel={t("voice.dictation.retryLabel")}
                      reducedMotion={props.reducedMotion}
                      onPress={() => void controller.retry()}
                    >
                      <View class="flex-row items-center gap-1">
                        <Icon name="rotate-cw" size="sm" tone="secondary-foreground" />
                        <Text class={isDesktop() ? "text-xs font-medium text-secondary-foreground" : "text-sm font-medium text-secondary-foreground"}>
                          {t("voice.dictation.retryAction")}
                        </Text>
                      </View>
                    </Button>
                  ) : null
                }

                {() =>
                  controller.permissionDenied() && controller.appSettingsAvailable() ? (
                    <Button
                      testID="dictation-open-settings-btn"
                      variant="primary"
                      size={controlSize()}
                      accessibilityLabel={t("voice.dictation.openSettingsAction")}
                      reducedMotion={props.reducedMotion}
                      onPress={() => void controller.openSettings()}
                    >
                      <View class="flex-row items-center gap-1">
                        <Icon name="external-link" size="sm" tone="primary-foreground" />
                        <Text class={isDesktop() ? "text-xs font-medium text-primary-foreground" : "text-sm font-medium text-primary-foreground"}>
                          {t("voice.dictation.openSettingsAction")}
                        </Text>
                      </View>
                    </Button>
                  ) : null
                }

                {() => {
                  if (controller.phase() !== "recording") return null;
                  return (
                    <>
                      <Button
                        testID="dictation-insert-btn"
                        variant="secondary"
                        size={controlSize()}
                        accessibilityLabel={t("voice.dictation.insertAction")}
                        onPress={() => {
                          finalAction.set("insert");
                          void controller.finish();
                        }}
                      >
                        {t("voice.dictation.insertAction")}
                      </Button>
                      <Button
                        testID="dictation-insert-send-btn"
                        variant="primary"
                        size={controlSize()}
                        accessibilityLabel={t("voice.dictation.insertAndSendAction")}
                        onPress={() => {
                          finalAction.set("send");
                          void controller.finish();
                        }}
                      >
                        {t("voice.dictation.insertAndSendAction")}
                      </Button>
                    </>
                  );
                }}

                <Button
                  testID="dictation-cancel-btn"
                  variant="ghost"
                  size={controlSize()}
                  accessibilityLabel={t("voice.dictation.cancelLabel")}
                  reducedMotion={props.reducedMotion}
                  onPress={() => {
                    if (controller.phase() === "empty") {
                      controller.dismissEmpty();
                    } else {
                      void controller.cancel();
                    }
                  }}
                >
                  <View class="flex-row items-center gap-1">
                    <Icon name="x" size="sm" tone="foreground" />
                    <Text class={isDesktop() ? "text-xs font-medium text-foreground" : "text-sm font-medium text-foreground"}>
                      {() =>
                        controller.phase() === "error" || controller.phase() === "empty"
                          ? t("voice.dictation.dismissAction")
                          : t("voice.dictation.cancelAction")
                      }
                    </Text>
                  </View>
                </Button>
              </View>
            </View>

            {/* Live streaming partial preview */}
            {() => {
              const partial = controller.partialText();
              if (!partial) return null;
              return (
                <Text
                  testID="dictation-partial-preview"
                  accessibilityLabel={t("voice.dictation.partialPreviewLabel")}
                  class="text-xs text-foreground"
                >
                  {partial}
                </Text>
              );
            }}

            {/* Preserved committed segments shown during error / retry continuation */}
            {() => {
              const committed = controller.committedSegments();
              if (committed.length === 0) return null;
              return (
                <View
                  testID="dictation-committed-preview"
                  class="flex-row flex-wrap items-center gap-1.5"
                >
                  <Text class="text-xs font-medium text-muted-foreground">
                    {t("voice.dictation.committedSavedLabel")}:
                  </Text>
                  <Text class="text-xs text-foreground">
                    {committed.join(" ")}
                  </Text>
                </View>
              );
            }}

            {/* Empty recording / no-speech feedback */}
            {() => {
              if (controller.phase() !== "empty") return null;
              return (
                <Text
                  testID="dictation-empty-guidance"
                  role="status"
                  class="text-xs text-muted-foreground"
                >
                  {emptyLabel()}
                </Text>
              );
            }}

            {/* Actionable permission-denied / generic error guidance */}
            {() => {
              const phase = controller.phase();
              const err = controller.errorInfo();
              if (phase !== "error" || !err) return null;
              const denied = controller.permissionDenied();
              return (
                <View
                  testID="dictation-error-guidance"
                  class="flex-row items-start gap-1.5"
                >
                  <Icon
                    name={denied ? "mic-off" : "alert-circle"}
                    size="sm"
                    tone="destructive"
                  />
                  <View class="min-w-0 flex-1 gap-0.5">
                    <Text class="text-xs font-medium text-destructive">
                      {denied ? t("voice.dictation.permissionDeniedTitle") : err.message}
                    </Text>
                    {denied ? (
                      <Text class="text-xs text-muted-foreground">
                        {isDesktop()
                          ? t("voice.dictation.permissionDeniedDesktop")
                          : t("voice.dictation.permissionDeniedMobile")}
                      </Text>
                    ) : null}
                  </View>
                </View>
              );
            }}
          </Surface>
        );
      }}
    </View>
  );
}

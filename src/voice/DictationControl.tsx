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
  /** Compact inline Paseo mode: renders only the single Mic icon button until recording/error is active. */
  compact?: boolean;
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

  effect(() => {
    cleanup(() => {
      controller.dispose();
    });
  });

  effect(() => props.onToggleReady?.(() => {
    if (!props.disabled || controller.phase() === "recording") controller.handlePress();
  }));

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
      case "error":
        return t("voice.dictation.statusError");
      default:
        return "";
    }
  };

  const isBusy = () => {
    const phase = controller.phase();
    return phase === "requesting_permission" || phase === "finalizing";
  };

  return (
    <View
      testID={props.testID ?? "dictation-control"}
      class={props.compact ? "min-w-0 flex-col gap-1.5" : "w-full min-w-0 flex-col gap-1.5"}
    >
      {/* Inline toolbar triggers: mic button (+ optional dual mode toggle in non-compact mode) */}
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
              ? "size-8 rounded-full px-0"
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

      {/* Active recording / finalizing / permission / error strip */}
      {() => {
        const isVisible =
          controller.phase() !== "idle" || controller.committedSegments().length > 0;
        if (!isVisible) return null;

        // Paseo compact DictationOverlay bar (clean accent pill with X / meter / Pencil / ArrowUp icons)
        if (props.compact && controller.phase() === "recording") {
          return (
            <View
              testID="dictation-status-panel"
              class="flex-row items-center gap-2 rounded-full bg-brand-accent px-2.5 py-1"
            >
              <Button
                testID="dictation-cancel-btn"
                variant="ghost"
                size="sm"
                class="size-7 rounded-full px-0"
                accessibilityLabel={t("voice.dictation.cancelLabel")}
                onPress={() => void controller.cancel()}
              >
                <Icon name="x" size="sm" tone="primary-foreground" />
              </Button>
              <AudioLevelMeter
                active
                elapsedMs={controller.elapsedMs()}
                levelAnim={levelAnim}
                reducedMotion={isReduced()}
              />
              <Button
                testID="dictation-insert-btn"
                variant="ghost"
                size="sm"
                class="size-7 rounded-full px-0"
                accessibilityLabel={t("voice.dictation.insertAction")}
                onPress={() => {
                  finalAction.set("insert");
                  void controller.finish();
                }}
              >
                <Icon name="pencil" size="sm" tone="primary-foreground" />
              </Button>
              {props.onFinalAndSend ? (
                <Button
                  testID="dictation-insert-send-btn"
                  variant="ghost"
                  size="sm"
                  class="size-7 rounded-full px-0"
                  accessibilityLabel={t("voice.dictation.insertAndSendAction")}
                  onPress={() => {
                    finalAction.set("send");
                    void controller.finish();
                  }}
                >
                  <Icon name="arrow-up" size="sm" tone="primary-foreground" />
                </Button>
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
                  controller.phase() === "error" ? (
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
                  onPress={() => void controller.cancel()}
                >
                  <View class="flex-row items-center gap-1">
                    <Icon name="x" size="sm" tone="foreground" />
                    <Text class={isDesktop() ? "text-xs font-medium text-foreground" : "text-sm font-medium text-foreground"}>
                      {() =>
                        controller.phase() === "error"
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

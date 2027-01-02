import {
  cleanup,
  createAnimatedValue,
  effect,
  reduceMotion,
  signal,
  Text,
  View,
  type AnimatedValue,
  type JSX,
} from "nsh";
import { t } from "nsh/i18n";
import {
  formatElapsedMmSs,
  isActiveVoiceState,
  type VoiceUiState,
} from "./voiceSessionStore";

export interface VoiceLevelBarsProps {
  /** Current Realtime Voice state driving semantic color tokens. */
  state: VoiceUiState;
  /** True when audio capture or playback is muted. */
  muted?: boolean;
  /** Session start timestamp (ms) used for the `tabular-nums` elapsed timer. */
  startedAtMs?: number | null;
  /** Optional external `AnimatedValue` driven directly by `HostApi.runVoiceLevelMeter`. */
  level?: AnimatedValue;
  /** Optional binder invoked with the native `AnimatedValue` (returns cleanup callback). */
  bindMeter?: (target: AnimatedValue) => () => void;
  /** Visual variant (`"default"` 5-bar meter or `"threeBar"` 3-bar volume meter). */
  variant?: "default" | "threeBar";
  /** Shows or hides the elapsed timer beside the bars (default `true`). */
  showTimer?: boolean;
  /** Optional reduced-motion override for deterministic previews/tests. */
  reducedMotion?: boolean;
  /** Optional stable test identifier. */
  testID?: string;
}

const BAR_GAINS: readonly number[] = [0.55, 0.85, 1.0, 0.8, 0.5];
const THREE_BAR_GAINS: readonly number[] = [0.85, 1.0, 0.72];

function resolveBarToneClass(state: VoiceUiState, muted: boolean, isThreeBar: boolean): string {
  if (muted) return "bg-muted-foreground";
  if (state === "interrupted") return "bg-destructive";
  if (isThreeBar) return "bg-foreground";
  if (state === "speaking") return "bg-info";
  if (state === "listening") return "bg-primary";
  if (state === "thinking" || state === "connecting") return "bg-warning";
  return "bg-muted-foreground";
}

function resolveReducedDotClass(state: VoiceUiState, muted: boolean): string {
  if (muted) return "bg-muted-foreground";
  if (state === "listening" || state === "speaking" || state === "interrupted") {
    return "bg-destructive";
  }
  if (state === "thinking" || state === "connecting") return "bg-warning";
  return "bg-muted-foreground";
}

/**
 * Native-animated audio level meter driven strictly via `AnimatedValue` (`createAnimatedValue(0)`
 * -> `HostApi.runVoiceLevelMeter(anim)`). ZERO per-frame TSX `signal.set()` updates.
 *
 * Under `reduceMotion()`, degrades completely to a static semantic recording dot (`bg-destructive`)
 * plus a `tabular-nums` elapsed session timer.
 */
export function VoiceLevelBars(props: VoiceLevelBarsProps): JSX.Element {
  const reduced = () => props.reducedMotion ?? reduceMotion();
  const active = () => isActiveVoiceState(props.state);
  const muted = () => Boolean(props.muted);
  const isThreeBar = () => props.variant === "threeBar";
  const showTimer = () => props.showTimer !== false;

  const levelAnim = props.level ?? createAnimatedValue(0);
  const nowMs = signal(Date.now());

  // Bind native Rust RMS pump strictly when active, unmuted, and motion is allowed.
  effect(() => {
    const shouldBind = active() && !muted() && !reduced() && Boolean(props.bindMeter);
    if (!shouldBind) {
      levelAnim.set(0);
      return;
    }
    const unbind = props.bindMeter?.(levelAnim);
    cleanup(() => {
      unbind?.();
      levelAnim.set(0);
    });
  });

  // 1 Hz elapsed clock text only — never used for audio level frames.
  effect(() => {
    const start = props.startedAtMs ?? null;
    if (!start || !active()) return;
    let alive = true;
    queueMicrotask(() => {
      if (alive) nowMs.set(Date.now());
    });
    const id = setInterval(() => {
      if (alive) nowMs.set(Date.now());
    }, 1000);
    cleanup(() => {
      alive = false;
      clearInterval(id);
    });
  });

  const elapsedLabel = () => {
    const start = props.startedAtMs ?? null;
    if (!start) return "00:00";
    return formatElapsedMmSs(nowMs() - start);
  };

  return (
    <View
      testID={props.testID ?? "voice-level-meter"}
      class="flex-row items-center gap-3"
    >
      {() => {
        if (reduced()) {
          return (
            <View
              testID="voice-level-reduced-indicator"
              role="status"
              accessibilityLabel={t("voice.realtime.levelMeterReducedA11y")}
              class="flex-row items-center gap-2"
            >
              <View
                testID="voice-level-static-dot"
                class={`size-2.5 shrink-0 rounded-full ${resolveReducedDotClass(props.state, muted())}`}
              />
              {showTimer() ? (
                <Text
                  testID="voice-elapsed-timer"
                  accessibilityLabel={t("voice.realtime.timerLabel")}
                  class="text-xs font-medium text-foreground tabular-nums"
                >
                  {elapsedLabel()}
                </Text>
              ) : null}
            </View>
          );
        }

        const gains = isThreeBar() ? THREE_BAR_GAINS : BAR_GAINS;
        return (
          <View
            testID="voice-level-bars"
            role="progressbar"
            accessibilityLabel={t("voice.realtime.levelMeterA11y")}
            class="flex-row items-center gap-3"
          >
            <View class={isThreeBar() ? "h-7 flex-row items-center gap-2" : "h-6 flex-row items-center gap-1"}>
              {gains.map((gain, idx) => {
                const scaleY = levelAnim.interpolate({
                  inputRange: [0, 1],
                  outputRange: [isThreeBar() ? 0.35 : 0.2, gain],
                });
                const opacity = levelAnim.interpolate({
                  inputRange: [0, 1],
                  outputRange: [muted() ? 0.3 : props.state === "speaking" ? 0.9 : 0.5, 1],
                });
                return (
                  <View
                    testID={`voice-level-bar-${idx}`}
                    class={`${isThreeBar() ? "h-7 w-2" : "h-6 w-1"} rounded-full ${resolveBarToneClass(
                      props.state,
                      muted(),
                      isThreeBar(),
                    )}`}
                    style={{
                      opacity,
                      transform: [{ scaleY }],
                    }}
                  />
                );
              })}
            </View>
            {showTimer() ? (
              <Text
                testID="voice-elapsed-timer"
                accessibilityLabel={t("voice.realtime.timerLabel")}
                class="text-xs font-medium text-muted-foreground tabular-nums"
              >
                {elapsedLabel()}
              </Text>
            ) : null}
          </View>
        );
      }}
    </View>
  );
}

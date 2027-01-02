import {
  createAnimatedValue,
  reduceMotion,
  Text,
  View,
  type AnimatedValue,
  type JSX,
} from "nsh";
import { t } from "nsh/i18n";
import { formatElapsedMs } from "./dictationStore";

const BAR_WEIGHTS = [0.48, 0.82, 1.0, 0.72, 0.42] as const;
const THREE_BAR_WEIGHTS = [0.68, 1.0, 0.74] as const;

/** Props for the native-animated [`AudioLevelMeter`] indicator. */
export interface AudioLevelMeterProps {
  /** Whether audio capture is actively recording. */
  active: boolean;
  /** Elapsed recording duration in milliseconds (updated on coarse 1 s ticks). */
  elapsedMs: number;
  /**
   * Native `AnimatedValue` (`0.0..=1.0`) pumped directly by `HostApi.runVoiceLevelMeter`
   * (zero per-frame TSX `signal.set()` calls).
   */
  levelAnim?: AnimatedValue;
  /** Visual variant (`"default"` 5-bar meter, or `"threeBar"` 3-bar volume meter). */
  variant?: "default" | "threeBar";
  /** Color tone (`"default"` semantic tokens, or `"on-accent"` for Paseo accent DictationOverlay). */
  tone?: "default" | "on-accent";
  /** Optional override for system `reduceMotion()` (used in previews and headless tests). */
  reducedMotion?: boolean;
  /** Optional stable test identifier for the meter container. */
  testID?: string;
  /** Optional layout-only classes. */
  class?: string;
}

/**
 * Native-animated voice level waveform meter paired with a `tabular-nums` elapsed timer.
 *
 * - Normal motion: semantic-token bars scaled directly by an NSH `AnimatedValue`
 *   interpolation graph (zero JS frame loops or per-frame `signal.set()`).
 * - Reduced motion (`reduceMotion()`): degrades cleanly to a static semantic recording
 *   dot (`bg-destructive` / `bg-primary-foreground` on accent) and `tabular-nums` elapsed timer.
 */
export function AudioLevelMeter(props: AudioLevelMeterProps): JSX.Element {
  const fallbackLevel = createAnimatedValue(0);
  const levelNode = props.levelAnim ?? fallbackLevel;
  const isThreeBar = () => props.variant === "threeBar";
  const isOnAccent = () => props.tone === "on-accent";

  const defaultScales = BAR_WEIGHTS.map((weight) =>
    levelNode.interpolate({
      inputRange: [0, 1],
      outputRange: [0.18, weight],
    }),
  );
  const threeBarScales = THREE_BAR_WEIGHTS.map((weight) =>
    levelNode.interpolate({
      inputRange: [0, 1],
      outputRange: [0.35, weight],
    }),
  );

  const isReduced = () => props.reducedMotion ?? reduceMotion();
  const elapsedLabel = () => formatElapsedMs(props.elapsedMs);

  return (
    <View
      testID={props.testID ?? "audio-level-meter"}
      role="status"
      accessibilityLabel={
        isReduced()
          ? t("voice.dictation.levelMeterReducedLabel")
          : t("voice.dictation.levelMeterLabel")
      }
      class={`flex-row items-center ${isThreeBar() ? "gap-3" : "gap-2"} ${props.class ?? ""}`}
    >
      {() => {
        if (isReduced()) {
          return (
            <View
              testID="audio-level-meter-static-dot"
              accessibilityLabel={t("voice.dictation.levelMeterReducedLabel")}
              class={`h-2.5 w-2.5 shrink-0 rounded-full ${
                isOnAccent() ? "bg-primary-foreground" : "bg-destructive"
              }`}
            />
          );
        }

        if (isThreeBar()) {
          return (
            <View
              testID="audio-level-meter-bars"
              class="h-6 w-10 flex-row items-center justify-center gap-1.5"
            >
              {threeBarScales.map((scaleY, idx) => (
                <View
                  testID={`audio-level-bar-${idx}`}
                  class={
                    isOnAccent()
                      ? props.active
                        ? "h-6 w-1.5 rounded-full bg-primary-foreground"
                        : "h-6 w-1.5 rounded-full bg-primary-foreground/50"
                      : props.active
                        ? "h-6 w-1.5 rounded-full bg-foreground"
                        : "h-6 w-1.5 rounded-full bg-muted-foreground/40"
                  }
                  style={{
                    transform: [{ scaleY }],
                  }}
                />
              ))}
            </View>
          );
        }

        return (
          <View
            testID="audio-level-meter-bars"
            class="h-4 flex-row items-center gap-0.5"
          >
            {defaultScales.map((scaleY, idx) => (
              <View
                testID={`audio-level-bar-${idx}`}
                class={
                  props.active
                    ? "h-4 w-0.5 rounded-full bg-primary"
                    : "h-4 w-0.5 rounded-full bg-muted-foreground/40"
                }
                style={{
                  transform: [{ scaleY }],
                }}
              />
            ))}
          </View>
        );
      }}
      <Text
        testID="audio-level-meter-elapsed"
        accessibilityLabel={t("voice.dictation.elapsedLabel", { time: elapsedLabel() })}
        class={
          isOnAccent()
            ? "font-mono text-base font-semibold text-primary-foreground tabular-nums"
            : "font-mono text-xs text-muted-foreground tabular-nums"
        }
      >
        {elapsedLabel()}
      </Text>
    </View>
  );
}

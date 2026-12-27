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
 * - Normal motion: 5 semantic-token bars scaled directly by an NSH `AnimatedValue`
 *   interpolation graph (zero JS frame loops or per-frame `signal.set()`).
 * - Reduced motion (`reduceMotion()`): degrades cleanly to a static semantic recording
 *   dot (`bg-destructive`) and `tabular-nums` elapsed timer without bar scaling or pulsing.
 */
export function AudioLevelMeter(props: AudioLevelMeterProps): JSX.Element {
  const fallbackLevel = createAnimatedValue(0);
  const levelNode = props.levelAnim ?? fallbackLevel;
  const barScales = BAR_WEIGHTS.map((weight) =>
    levelNode.interpolate({
      inputRange: [0, 1],
      outputRange: [0.18, weight],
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
      class={`flex-row items-center gap-2 ${props.class ?? ""}`}
    >
      {() =>
        isReduced() ? (
          <View
            testID="audio-level-meter-static-dot"
            accessibilityLabel={t("voice.dictation.levelMeterReducedLabel")}
            class="h-2.5 w-2.5 shrink-0 rounded-full bg-destructive"
          />
        ) : (
          <View
            testID="audio-level-meter-bars"
            class="h-4 flex-row items-center gap-0.5"
          >
            {barScales.map((scaleY, idx) => (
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
        )
      }
      <Text
        testID="audio-level-meter-elapsed"
        accessibilityLabel={t("voice.dictation.elapsedLabel", { time: elapsedLabel() })}
        class="font-mono text-xs text-muted-foreground"
        style={{ fontVariant: ["tabular-nums"] }}
      >
        {elapsedLabel()}
      </Text>
    </View>
  );
}

import {
  cleanup,
  createAnimatedValue,
  createMotion,
  effect,
  motions,
  Text,
  View,
  type JSX,
} from "nsh";
import { t } from "nsh/i18n";
import { effectiveReducedMotion } from "../controls/styles";
import { motionDuration } from "../motion";

export interface IndicatorBaseProps {
  /** Optional reduced-motion override for tests/previews. */
  reducedMotion?: boolean;
  /** Optional stable test identifier. */
  testID?: string;
  /** Optional layout-only classes. */
  class?: string;
}

export interface RunningIndicatorProps extends IndicatorBaseProps {
  /** Accessible label announced while agent turn is active. */
  label?: string;
}

/**
 * Native-animated active turn running indicator (100% NSH native animation primitives;
 * zero JS `setInterval` / `requestAnimationFrame` loops).
 * Degrades cleanly under `reduceMotion()` to a static semantic badge with subtle opacity.
 */
export function RunningIndicator(props: RunningIndicatorProps): JSX.Element {
  const reduced = () => effectiveReducedMotion(props.reducedMotion);
  const pulse = createAnimatedValue(1);

  effect(() => {
    if (reduced()) {
      void pulse.stop();
      pulse.set(0.85);
      return;
    }

    const anim = pulse.keyframes(
      [
        { offset: 0, value: 0.4 },
        { offset: 0.5, value: 1 },
        { offset: 1, value: 0.4 },
      ],
      {
        duration: motionDuration.slow * 3,
        iterations: "infinite",
      },
    );
    void anim;

    cleanup(() => {
      void pulse.stop();
    });
  });

  return (
    <View
      testID={props.testID}
      role="status"
      accessibilityLabel={props.label ?? t("timeline.running")}
      accessibilityState={{ busy: true }}
      class={`flex-row items-center gap-2 rounded-full border border-info/30 bg-info/10 px-2.5 py-1 ${props.class ?? ""}`}
    >
      <View
        class="h-2 w-2 rounded-full bg-info"
        style={{ opacity: pulse }}
      />
      <Text class="text-xs font-medium text-foreground">
        {props.label ?? t("timeline.running")}
      </Text>
    </View>
  );
}

export interface StatusRingProps extends IndicatorBaseProps {
  /** Whether the agent is actively running. */
  active?: boolean;
  /** Ring diameter token (`"sm"` = 14px, `"md"` = 18px). */
  size?: "sm" | "md";
}

/**
 * Native-animated status ring driven by `createMotion` + `motions.spin` (zero JS frame loops).
 * Degrades to a static semantic border ring under `reduceMotion()`.
 */
export function StatusRing(props: StatusRingProps): JSX.Element {
  const reduced = () => effectiveReducedMotion(props.reducedMotion);
  const active = () => props.active !== false;
  const motion = createMotion();

  effect(() => {
    if (!active() || reduced()) {
      motion.stop();
      motion.rotate.set(0);
      motion.opacity.set(active() ? 0.85 : 0.45);
      return;
    }

    motion.opacity.set(1);
    void motion.play({
      ...motions.spin,
      duration: 900,
      easing: "linear",
      iterations: "infinite",
      ignoreReduceMotion: true,
    });

    cleanup(() => {
      motion.stop();
    });
  });

  const sizeClass = () => (props.size === "md" ? "h-4.5 w-4.5" : "h-3.5 w-3.5");
  const borderClass = () =>
    active()
      ? reduced()
        ? "border-2 border-info"
        : "border-2 border-info/30 border-t-info"
      : "border-2 border-muted-foreground/40";

  return (
    <View
      testID={props.testID}
      role="progressbar"
      accessibilityLabel={active() ? t("timeline.running") : t("timeline.idle")}
      accessibilityState={{ busy: active() }}
      class={`shrink-0 rounded-full ${sizeClass()} ${borderClass()} ${props.class ?? ""}`}
      style={motion.style}
    />
  );
}

export interface ToolShimmerProps extends IndicatorBaseProps {
  /** Optional width class for the shimmer bar. */
  widthClass?: string;
}

/**
 * Native-animated shimmer bar shown for in-flight tool calls.
 * Uses `createAnimatedValue` native keyframes (zero JS loops).
 * Under `reduceMotion()`, displays a calm soft-opacity pulse band.
 */
export function ToolShimmer(props: ToolShimmerProps): JSX.Element {
  const reduced = () => effectiveReducedMotion(props.reducedMotion);
  const opacity = createAnimatedValue(0.6);

  effect(() => {
    if (reduced()) {
      void opacity.stop();
      opacity.set(0.55);
      return;
    }

    void opacity.keyframes(
      [
        { offset: 0, value: 0.3 },
        { offset: 0.5, value: 0.9 },
        { offset: 1, value: 0.3 },
      ],
      {
        duration: 1200,
        iterations: "infinite",
      },
    );

    cleanup(() => {
      void opacity.stop();
    });
  });

  return (
    <View
      testID={props.testID}
      role="progressbar"
      accessibilityLabel={t("timeline.toolRunning")}
      accessibilityState={{ busy: true }}
      class={`h-2 overflow-hidden rounded-full bg-muted ${props.widthClass ?? "w-20"} ${props.class ?? ""}`}
    >
      <View
        class="h-full w-full rounded-full bg-info/60"
        style={{ opacity }}
      />
    </View>
  );
}

/**
 * Inline streaming caret rendered inside `TextView.streamingCaret`.
 * Animated natively via `createAnimatedValue` keyframes; degrades to a calm
 * static semantic bar under `reduceMotion()`.
 */
export function StreamingCaret(props: IndicatorBaseProps): JSX.Element {
  const reduced = () => effectiveReducedMotion(props.reducedMotion);
  const opacity = createAnimatedValue(1);

  effect(() => {
    if (reduced()) {
      void opacity.stop();
      opacity.set(0.7);
      return;
    }

    void opacity.keyframes(
      [
        { offset: 0, value: 1 },
        { offset: 0.49, value: 1 },
        { offset: 0.5, value: 0.15 },
        { offset: 1, value: 0.15 },
      ],
      {
        duration: 900,
        iterations: "infinite",
      },
    );

    cleanup(() => {
      void opacity.stop();
    });
  });

  return (
    <View
      testID={props.testID}
      class={`ml-0.5 inline-flex h-3.5 w-1.5 rounded-xs bg-primary align-middle ${props.class ?? ""}`}
      style={{ opacity }}
    />
  );
}

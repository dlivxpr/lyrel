import {
  cleanup,
  createAnimatedValue,
  createMotion,
  effect,
  motions,
  signal,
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
 * Formats an elapsed duration matching Paseo's `formatDuration`:
 * `5s`, `31s`, `1m 4s`, `1h 2m`.
 */
export function formatElapsedDuration(ms: number): string {
  const totalSeconds = Math.max(0, Math.floor(ms / 1000));
  if (totalSeconds < 60) return `${totalSeconds}s`;
  const minutes = Math.floor(totalSeconds / 60);
  const seconds = totalSeconds % 60;
  if (minutes < 60) {
    return seconds > 0 ? `${minutes}m ${seconds}s` : `${minutes}m`;
  }
  const hours = Math.floor(minutes / 60);
  const remMinutes = minutes % 60;
  return remMinutes > 0 ? `${hours}h ${remMinutes}m` : `${hours}h`;
}

/**
 * Paseo's synchronized 14px 2×3 six-dot Braille-like `SyncedLoader`
 * (`SYNCED_LOADER_DOT_COUNT = 6`, `950ms` clockwise pulse cycle).
 */
export function SyncedLoader(props: IndicatorBaseProps): JSX.Element {
  const reduced = () => effectiveReducedMotion(props.reducedMotion);
  const phase = signal(0);

  // Clockwise 2×3 grid step indices matching Paseo `components/synced-loader/index.tsx`
  const GRID_STEPS = [
    [0, 1],
    [5, 2],
    [4, 3],
  ] as const;
  const OPACITIES = [1, 0.14, 0.78, 0.14, 0.56, 0.34] as const;

  effect(() => {
    if (reduced()) {
      phase.set(0);
      return;
    }
    const id = setInterval(() => {
      phase.update((p) => (p + 1) % 6);
    }, 158);
    cleanup(() => clearInterval(id));
  });

  const dotOpacity = (step: number): number => {
    const idx = (step - phase() + 6) % 6;
    return OPACITIES[idx];
  };

  return (
    <View
      testID={props.testID}
      role="progressbar"
      accessibilityLabel={t("timeline.running")}
      accessibilityState={{ busy: true }}
      class={`shrink-0 items-center justify-center ${props.class ?? ""}`}
      style={{ width: 14, height: 14, gap: 2 }}
    >
      {GRID_STEPS.map((pair) => (
        <View class="flex-row items-center justify-center" style={{ gap: 2.5 }}>
          {pair.map((step) => (
            <View
              class="rounded-full bg-foreground"
              style={{
                width: 3,
                height: 3,
                opacity: dotOpacity(step),
              }}
            />
          ))}
        </View>
      ))}
    </View>
  );
}

export interface LiveElapsedProps {
  /** Epoch milliseconds when the turn started. */
  startedAtMs?: number | null;
  /** Optional prefix (e.g. `"Worked for"`). */
  prefix?: string;
  readonly testID?: string;
  readonly class?: string;
}

/** 1-second ticking elapsed duration matching Paseo's `LiveElapsed` (`tabular-nums`). */
export function LiveElapsed(props: LiveElapsedProps): JSX.Element {
  const now = signal(Date.now());
  const baseMs = props.startedAtMs ?? Date.now();

  effect(() => {
    const id = setInterval(() => {
      now.set(Date.now());
    }, 1000);
    cleanup(() => clearInterval(id));
  });

  const label = () => {
    const elapsed = formatElapsedDuration(Math.max(0, now() - (props.startedAtMs ?? baseMs)));
    return props.prefix ? `${props.prefix} ${elapsed}` : elapsed;
  };

  return (
    <Text
      testID={props.testID}
      class={`text-[13px] text-muted-foreground ${props.class ?? ""}`}
      style={{ fontVariant: ["tabular-nums"] }}
    >
      {label()}
    </Text>
  );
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

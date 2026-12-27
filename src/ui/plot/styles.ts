import { token } from "nsh";
import type { ColorScale, PlotMotion } from "nsh/base/plot";
import {
  motionDuration,
  motionEasing,
  motionSpring,
} from "../motion";

/** Ordered semantic chart series token keys defined in `theme.json`. */
export const PLOT_SERIES_TOKENS = [
  "chart-1",
  "chart-2",
  "chart-3",
  "chart-4",
  "chart-5",
] as const;

/** Semantic chart series token name (`chart-1`..`chart-5`). */
export type PlotSeriesToken = (typeof PLOT_SERIES_TOKENS)[number];

/** Semantic color token roles permitted inside `src/ui/plot/`. */
export type PlotColorToken =
  | PlotSeriesToken
  | "primary"
  | "success"
  | "warning"
  | "info"
  | "destructive"
  | "muted-foreground"
  | "border";

/** Semantic status tone for usage metrics, quota bars, and gauges. */
export type PlotTone = "default" | "series" | "warning" | "critical" | "success" | "info";

/** Resolved usage severity derived from utilization ratio thresholds. */
export type UsageRatioTone = "default" | "warning" | "critical";

/** Default warning threshold (80% utilization). */
export const DEFAULT_USAGE_WARNING_THRESHOLD = 0.8;

/** Default critical threshold (95% utilization). */
export const DEFAULT_USAGE_CRITICAL_THRESHOLD = 0.95;

const FILL_TOKEN_CLASSES: Record<PlotColorToken, string> = {
  "chart-1": "fill-chart-1",
  "chart-2": "fill-chart-2",
  "chart-3": "fill-chart-3",
  "chart-4": "fill-chart-4",
  "chart-5": "fill-chart-5",
  primary: "fill-primary",
  success: "fill-success",
  warning: "fill-warning",
  info: "fill-info",
  destructive: "fill-destructive",
  "muted-foreground": "fill-muted-foreground",
  border: "fill-border",
};

const STROKE_TOKEN_CLASSES: Record<PlotColorToken, string> = {
  "chart-1": "stroke-chart-1",
  "chart-2": "stroke-chart-2",
  "chart-3": "stroke-chart-3",
  "chart-4": "stroke-chart-4",
  "chart-5": "stroke-chart-5",
  primary: "stroke-primary",
  success: "stroke-success",
  warning: "stroke-warning",
  info: "stroke-info",
  destructive: "stroke-destructive",
  "muted-foreground": "stroke-muted-foreground",
  border: "stroke-border",
};

const BG_TOKEN_CLASSES: Record<PlotColorToken, string> = {
  "chart-1": "bg-chart-1",
  "chart-2": "bg-chart-2",
  "chart-3": "bg-chart-3",
  "chart-4": "bg-chart-4",
  "chart-5": "bg-chart-5",
  primary: "bg-primary",
  success: "bg-success",
  warning: "bg-warning",
  info: "bg-info",
  destructive: "bg-destructive",
  "muted-foreground": "bg-muted-foreground",
  border: "bg-border",
};

const TEXT_TOKEN_CLASSES: Record<PlotColorToken, string> = {
  "chart-1": "text-chart-1",
  "chart-2": "text-chart-2",
  "chart-3": "text-chart-3",
  "chart-4": "text-chart-4",
  "chart-5": "text-chart-5",
  primary: "text-primary",
  success: "text-success",
  warning: "text-warning",
  info: "text-info",
  destructive: "text-destructive",
  "muted-foreground": "text-muted-foreground",
  border: "text-border",
};

/**
 * Returns the static Tailwind class for a semantic plot color token and paint
 * channel so class extraction preserves every role in all builds.
 */
export function resolvePlotSeriesClass(
  colorToken: PlotColorToken,
  channel: "fill" | "stroke" | "bg" | "text",
): string {
  if (channel === "fill") return FILL_TOKEN_CLASSES[colorToken];
  if (channel === "stroke") return STROKE_TOKEN_CLASSES[colorToken];
  if (channel === "bg") return BG_TOKEN_CLASSES[colorToken];
  return TEXT_TOKEN_CLASSES[colorToken];
}

/**
 * Resolves a semantic token name for a plot tone and series index.
 */
export function resolvePlotToneToken(tone: PlotTone = "series", index = 0): PlotColorToken {
  switch (tone) {
    case "warning":
      return "warning";
    case "critical":
      return "destructive";
    case "success":
      return "success";
    case "info":
      return "info";
    case "default":
      return "chart-1";
    case "series": {
      const safeIndex = Math.abs(Math.floor(index)) % PLOT_SERIES_TOKENS.length;
      return PLOT_SERIES_TOKENS[safeIndex] ?? "chart-1";
    }
  }
}

/**
 * Classifies a utilization ratio (`used / limit`, `0..1+`) into normal,
 * warning, or critical semantic severity.
 */
export function resolveUsageRatioTone(
  ratio: number,
  warningThreshold = DEFAULT_USAGE_WARNING_THRESHOLD,
  criticalThreshold = DEFAULT_USAGE_CRITICAL_THRESHOLD,
): UsageRatioTone {
  if (!Number.isFinite(ratio)) return "default";
  if (ratio >= criticalThreshold) return "critical";
  if (ratio >= warningThreshold) return "warning";
  return "default";
}

/**
 * Reactive palette array resolving `chart-1`..`chart-5` from the active theme.
 * Call inside reactive JSX bindings or closures so light/dark switches update live.
 */
export function buildPlotColorPalette(): string[] {
  return PLOT_SERIES_TOKENS.map((key) => token(key));
}

/**
 * Reactive ordinal `ColorScale` covering all series tokens (`chart-1`..`chart-5`)
 * and semantic status tokens (`warning`, `destructive`, `success`, `info`).
 */
export function buildPlotSemanticColorScale(): ColorScale {
  return {
    type: "ordinal",
    domain: [
      "chart-1",
      "chart-2",
      "chart-3",
      "chart-4",
      "chart-5",
      "primary",
      "success",
      "warning",
      "info",
      "destructive",
      "muted-foreground",
      "border",
    ],
    range: [
      token("chart-1"),
      token("chart-2"),
      token("chart-3"),
      token("chart-4"),
      token("chart-5"),
      token("primary"),
      token("success"),
      token("warning"),
      token("info"),
      token("destructive"),
      token("muted-foreground"),
      token("border"),
    ],
    unknown: token("chart-1"),
  };
}

/**
 * Builds NSH `PlotMotion` aligned with `src/ui/motion.ts` tokens.
 * Returns `null` under reduced motion so marks, hovers, and updates snap immediately.
 */
export function buildPlotMotion(reduced: boolean): PlotMotion | null {
  if (reduced) return null;
  return {
    pointer: { ...motionSpring.snappy },
    enter: { duration: motionDuration.fast, easing: motionEasing.enter },
    exit: { duration: motionDuration.fast, easing: motionEasing.exit },
    appear: { duration: motionDuration.slow, easing: motionEasing.settle },
    update: { duration: motionDuration.normal, easing: motionEasing.settle },
  };
}

/** Default semantic Tailwind classes for `PlotAxis` tick labels. */
export function buildPlotAxisLabelClass(): string {
  return "text-xs text-muted-foreground tabular-nums";
}

/** Default semantic Tailwind classes for `PlotAxis` domain/baseline lines. */
export function buildPlotAxisLineClass(): string {
  return "bg-border";
}

/** Default semantic Tailwind classes for `PlotAxis` tick marks. */
export function buildPlotAxisTickClass(placement: "bottom" | "top" | "left" | "right"): string {
  return placement === "left" || placement === "right"
    ? "h-px w-1.5 bg-border"
    : "h-1.5 w-px bg-border";
}

/** Default semantic Tailwind classes for `Grid` lines. */
export function buildPlotGridClass(): string {
  return "stroke-border";
}

/** Default semantic Tailwind classes for `Plot` hover cross lines. */
export function buildPlotCrossLineClass(): string {
  return "bg-border/70";
}

/** Default semantic Tailwind classes for `Plot` hover dots. */
export function buildPlotHoverDotClass(): string {
  return "size-2 rounded-full border-2 border-card bg-primary";
}

/** Default semantic Tailwind classes for `Plot` tooltip surfaces. */
export function buildPlotTooltipClass(): string {
  return "rounded-(--radius) border border-border bg-popover px-2.5 py-1.5 shadow-md";
}

/** Default semantic focus ring classes for interactive `Plot` elements. */
export const PLOT_FOCUS_CLASS =
  "rounded-(--radius) focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring";

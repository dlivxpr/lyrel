import { Canvas, colorScheme, Path2D, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { themePreset } from "../store/appearance_store";
import { buildNshThemeForPreset } from "../ui/themes";

export type ContextWindowRingTone = "muted" | "warning" | "danger";

export interface ContextWindowProjection {
  readonly usedTokens: number;
  readonly maxTokens: number;
  readonly ratio: number;
  readonly percent: number;
  readonly tone: ContextWindowRingTone;
}

/** Clamps a context usage ratio while preserving a zero denominator as empty. */
export function projectContextWindow(
  inputTokens: number | null | undefined,
  outputTokens: number | null | undefined,
  maxTokens: number | null | undefined,
): ContextWindowProjection {
  const input = Number.isFinite(inputTokens) && (inputTokens ?? 0) > 0 ? inputTokens as number : 0;
  const output = Number.isFinite(outputTokens) && (outputTokens ?? 0) > 0 ? outputTokens as number : 0;
  const max = Number.isFinite(maxTokens) && (maxTokens ?? 0) > 0 ? maxTokens as number : 0;
  const usedTokens = input + output;
  const ratio = max > 0 ? Math.min(1, usedTokens / max) : 0;
  const percent = Math.round(ratio * 100);
  return {
    usedTokens,
    maxTokens: max,
    ratio,
    percent,
    tone: percent >= 90 ? "danger" : percent >= 70 ? "warning" : "muted",
  };
}

/** Returns an SVG-compatible arc path for the visible ratio. */
export function contextArcPath(ratio: number, radius = 7, center = 8): string {
  const safe = Math.max(0, Math.min(1, Number.isFinite(ratio) ? ratio : 0));
  if (safe <= 0) return "";
  const start = -Math.PI / 2;
  const end = start + safe * Math.PI * 2;
  const x1 = center + radius * Math.cos(start);
  const y1 = center + radius * Math.sin(start);
  if (safe >= 0.9999) {
    return [
      `M ${center} ${center - radius}`,
      `A ${radius} ${radius} 0 1 1 ${center} ${center + radius}`,
      `A ${radius} ${radius} 0 1 1 ${center} ${center - radius}`,
    ].join(" ");
  }
  const x2 = center + radius * Math.cos(end);
  const y2 = center + radius * Math.sin(end);
  const largeArc = safe > 0.5 ? 1 : 0;
  return `M ${x1} ${y1} A ${radius} ${radius} 0 ${largeArc} 1 ${x2} ${y2}`;
}

function formatTokens(value: number): string {
  if (value >= 1_000_000) return `${(value / 1_000_000).toFixed(1)}m`;
  if (value >= 1_000) return `${(value / 1_000).toFixed(1)}k`;
  return `${value}`;
}

export interface ContextWindowRingProps {
  inputTokens?: number | null;
  outputTokens?: number | null;
  maxTokens?: number | null;
  /** Hit-area diameter in dp (default `28`, matching Paseo `TOOLBAR_DISC_SIZE`). */
  size?: number;
  /** Ring SVG diameter in dp (default `14`, matching Paseo `SVG_SIZE`). */
  ringSize?: number;
  /** Stroke width in dp (default `2`, matching Paseo `STROKE_WIDTH`). */
  strokeWidth?: number;
  testID?: string;
}

/** Paseo-aligned clean 14px context usage ring drawn with NSH Canvas (zero center numeral). */
export function ContextWindowRing(props: ContextWindowRingProps): JSX.Element {
  const projection = () =>
    projectContextWindow(props.inputTokens, props.outputTokens, props.maxTokens ?? 0);
  const slotSize = props.size ?? 28;
  const ringSize = props.ringSize ?? 14;
  const stroke = props.strokeWidth ?? 2;
  const resolvedVars = () => {
    const scheme = colorScheme() === "light" ? "light" : "dark";
    const built = buildNshThemeForPreset(themePreset());
    const map = (built.cssVars?.[scheme] ?? {}) as Record<string, string>;
    return map;
  };
  const tone = () => {
    const vars = resolvedVars();
    switch (projection().tone) {
      case "danger": return vars["status-danger"] ?? vars.destructive ?? "#ef4444";
      case "warning": return vars.warning ?? "#f59e0b";
      default: return vars["muted-foreground"] ?? "#a1a1aa";
    }
  };
  return (
    <View
      testID={props.testID ?? "composer-context-usage"}
      accessibilityLabel={
        projection().maxTokens > 0
          ? t("contextWindow.accessibility", { percentage: projection().percent })
          : t("contextWindow.accessibilityNoData")
      }
      class="items-center justify-center rounded-full hover:bg-surface-2"
      style={{ width: slotSize, height: slotSize }}
    >
      <Canvas
        testID="composer-context-ring-canvas"
        style={{ width: ringSize, height: ringSize }}
        draw={(cx, dimensions) => {
          const vars = resolvedVars();
          const center = dimensions.width / 2;
          const radius = Math.max(1, center - stroke / 2);
          cx.lineWidth = stroke;
          cx.lineCap = "round";
          cx.strokeStyle = vars["surface-3"] ?? vars["border-accent"] ?? vars.border ?? "#52525b";
          cx.beginPath();
          cx.arc(center, center, radius, 0, Math.PI * 2);
          cx.stroke();
          const path = contextArcPath(projection().ratio, radius, center);
          if (path) {
            cx.strokeStyle = tone();
            cx.stroke(new Path2D(path));
          }
        }}
      />
    </View>
  );
}

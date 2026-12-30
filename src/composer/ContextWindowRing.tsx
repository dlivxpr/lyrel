import { Canvas, Path2D, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";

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
  size?: number;
  testID?: string;
}

/** Context usage ring drawn with NSH Canvas and a true SVG-compatible arc path. */
export function ContextWindowRing(props: ContextWindowRingProps): JSX.Element {
  const projection = () =>
    projectContextWindow(props.inputTokens, props.outputTokens, props.maxTokens ?? 200_000);
  const size = props.size ?? 28;
  const stroke = 2;
  const tone = () => {
    switch (projection().tone) {
      case "danger": return "var(--destructive)";
      case "warning": return "var(--warning)";
      default: return "var(--muted-foreground)";
    }
  };
  return (
    <View
      testID={props.testID ?? "composer-context-usage"}
      accessibilityLabel={t("composerDeep.contextUsageA11y", {
        percent: projection().percent,
        used: formatTokens(projection().usedTokens),
      })}
      class="items-center justify-center rounded-full hover:bg-accent/60"
      style={{ width: size, height: size }}
    >
      <Canvas
        testID="composer-context-ring-canvas"
        style={{ width: size, height: size }}
        draw={(cx, dimensions) => {
          const center = dimensions.width / 2;
          const radius = Math.max(1, center - stroke);
          cx.lineWidth = stroke;
          cx.lineCap = "round";
          cx.strokeStyle = "var(--border)";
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
      <Text class="absolute text-[8px] font-semibold text-foreground tabular-nums">
        {projection().percent}
      </Text>
    </View>
  );
}

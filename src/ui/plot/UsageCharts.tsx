import { signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { effectiveReducedMotion } from "../controls/styles";
import { Badge, Empty } from "../data";
import { Arc, Area, Bar, Grid, Line, Plot, PlotAxis } from "./Plot";
import {
  buildPlotTooltipClass,
  DEFAULT_USAGE_CRITICAL_THRESHOLD,
  DEFAULT_USAGE_WARNING_THRESHOLD,
  resolvePlotSeriesClass,
  resolvePlotToneToken,
  resolveUsageRatioTone,
  type PlotColorToken,
  type PlotTone,
} from "./styles";

/** Single quota window entry rendered by [`QuotaBarChart`]. */
export interface QuotaBarItem {
  /** Stable identifier for the quota window. */
  id: string;
  /** Short axis label (e.g. `"5h"`, `"Daily"`, `"Weekly"`). */
  label: string;
  /** Current usage value. */
  used: number;
  /** Optional maximum quota limit. When omitted, `used` is plotted directly. */
  limit?: number;
  /** Optional formatted display label shown in tooltips and accessible summaries. */
  valueLabel?: string;
  /** Optional detail line (e.g. reset countdown). */
  detail?: string;
  /** Optional semantic tone override. Otherwise computed from `used / limit`. */
  tone?: PlotTone;
}

/** Props for the semantic [`QuotaBarChart`] component. */
export interface QuotaBarChartProps {
  /** Quota windows to compare. Empty array renders the structured empty state. */
  items: QuotaBarItem[];
  /** Bar orientation. Defaults to `"horizontal"`. */
  orientation?: "horizontal" | "vertical";
  /** Plot height in points. Defaults to `180`. */
  height?: number;
  /** Ratio threshold for warning styling (`warning` token). Defaults to `0.8`. */
  warningThreshold?: number;
  /** Ratio threshold for critical styling (`destructive` token). Defaults to `0.95`. */
  criticalThreshold?: number;
  /** Optional custom empty state title. */
  emptyTitle?: string;
  /** Optional custom empty state description. */
  emptyDescription?: string;
  /** Optional reduced-motion override for previews and tests. */
  reducedMotion?: boolean;
  /** Optional accessible label describing the chart. */
  accessibilityLabel?: string;
  /** Optional stable test identifier. */
  testID?: string;
  /** Optional layout-only classes for the wrapper container. */
  class?: string;
}

interface ResolvedQuotaRow {
  index: number;
  id: string;
  label: string;
  used: number;
  limit: number | null;
  plotValue: number;
  ratio: number | null;
  valueLabel: string;
  detail: string | null;
  colorKey: PlotColorToken;
  severity: "default" | "warning" | "critical";
}

function resolveQuotaRows(
  items: QuotaBarItem[],
  warningThreshold: number,
  criticalThreshold: number,
): ResolvedQuotaRow[] {
  return items.map((item, index) => {
    const hasLimit = typeof item.limit === "number" && Number.isFinite(item.limit) && item.limit > 0;
    const ratio = hasLimit ? item.used / (item.limit as number) : null;
    const severity =
      item.tone === "critical"
        ? "critical"
        : item.tone === "warning"
          ? "warning"
          : ratio !== null
            ? resolveUsageRatioTone(ratio, warningThreshold, criticalThreshold)
            : "default";

    const colorKey: PlotColorToken = item.tone
      ? resolvePlotToneToken(item.tone, index)
      : severity === "critical"
        ? "destructive"
        : severity === "warning"
          ? "warning"
          : resolvePlotToneToken("series", index);

    const valueLabel =
      item.valueLabel ??
      (hasLimit
        ? t("ui.plot.percentValue", { percent: Math.round((ratio ?? 0) * 100) })
        : String(item.used));

    return {
      index,
      id: item.id,
      label: item.label,
      used: item.used,
      limit: hasLimit ? (item.limit as number) : null,
      plotValue: hasLimit ? Math.max(0, Math.round((ratio ?? 0) * 1000) / 10) : Math.max(0, item.used),
      ratio,
      valueLabel,
      detail: item.detail ?? null,
      colorKey,
      severity,
    };
  });
}

/**
 * Semantic quota window comparison bar chart built strictly over `src/ui/plot`
 * (`nsh/base/plot`). Automatically elevates bars to `warning` / `destructive`
 * tokens when usage crosses configured thresholds, supports horizontal &
 * vertical orientation, shows an accessible tooltip, and renders an `Empty`
 * state when no data is available.
 */
export function QuotaBarChart(props: QuotaBarChartProps): JSX.Element {
  const hoveredIndex = signal<number | null>(null);
  const reduced = () => effectiveReducedMotion(props.reducedMotion);
  const orientation = () => props.orientation ?? "horizontal";
  const height = () => props.height ?? 180;
  const rows = () =>
    resolveQuotaRows(
      props.items,
      props.warningThreshold ?? DEFAULT_USAGE_WARNING_THRESHOLD,
      props.criticalThreshold ?? DEFAULT_USAGE_CRITICAL_THRESHOLD,
    );

  const hasPercentageScale = () => rows().every((row) => row.limit !== null);
  const maxValue = () => {
    const current = rows();
    if (current.length === 0) return 100;
    const peak = Math.max(...current.map((r) => r.plotValue), 0);
    if (hasPercentageScale()) return Math.max(100, Math.ceil(peak / 10) * 10);
    return peak > 0 ? Math.ceil(peak * 1.1) : 100;
  };

  const statusCounts = () => {
    let warning = 0;
    let critical = 0;
    for (const row of rows()) {
      if (row.severity === "critical") critical += 1;
      else if (row.severity === "warning") warning += 1;
    }
    return { warning, critical };
  };

  const accessibilityValueText = () => {
    const active = hoveredIndex();
    const currentRows = rows();
    if (active !== null && currentRows[active]) {
      const row = currentRows[active];
      return `${row.label}: ${row.valueLabel}`;
    }
    const summary = currentRows.map((r) => `${r.label} ${r.valueLabel}`).join(", ");
    return summary || t("ui.plot.emptyTitle");
  };

  return (
    <View class={`gap-2 ${props.class ?? ""}`}>
      {() => {
        const counts = statusCounts();
        if (rows().length === 0 || (counts.warning === 0 && counts.critical === 0)) {
          return null;
        }
        return (
          <View class="flex-row flex-wrap items-center gap-1.5">
            {counts.critical > 0 ? (
              <Badge variant="destructive" size="sm">
                {t("ui.plot.criticalBadge")}
              </Badge>
            ) : null}
            {counts.warning > 0 ? (
              <Badge variant="warning" size="sm">
                {t("ui.plot.warningBadge")}
              </Badge>
            ) : null}
          </View>
        );
      }}

      {() => {
        const currentRows = rows();
        if (currentRows.length === 0) {
          return (
            <View
              testID={props.testID}
              class="min-h-40 items-center justify-center rounded-(--radius) border border-border bg-muted/30"
            >
              <Empty
                icon="info"
                title={props.emptyTitle ?? t("ui.plot.emptyTitle")}
                description={props.emptyDescription ?? t("ui.plot.emptyDescription")}
              />
            </View>
          );
        }

        const isHorizontal = orientation() === "horizontal";
        const domainMax = maxValue();
        const hoveredRow = () => {
          const idx = hoveredIndex();
          return idx !== null ? currentRows[idx] ?? null : null;
        };

        const maxLabelLen = currentRows.reduce(
          (max, row) => Math.max(max, row.label.length),
          0,
        );
        const horizontalLeftPad = Math.max(56, Math.min(144, maxLabelLen * 7 + 12));

        return (
          <View
            class={
              isHorizontal
                ? "w-full pb-6 pr-3 pt-2"
                : "w-full pb-7 pl-10 pr-3 pt-2"
            }
            style={isHorizontal ? { paddingLeft: horizontalLeftPad } : undefined}
          >
            <Plot<ResolvedQuotaRow>
              testID={props.testID}
              data={currentRows}
              xScale={
                isHorizontal
                  ? { type: "linear", domain: [0, domainMax] }
                  : { type: "band", paddingInner: 0.28, paddingOuter: 0.14 }
              }
              yScale={
                isHorizontal
                  ? { type: "band", paddingInner: 0.28, paddingOuter: 0.14 }
                  : { type: "linear", domain: [0, domainMax] }
              }
              reducedMotion={reduced()}
              accessibilityLabel={props.accessibilityLabel ?? t("ui.plot.quotaBarLabel")}
              accessibilityValue={{
                min: 0,
                max: domainMax,
                now: hoveredRow()?.plotValue ?? null,
                text: accessibilityValueText(),
              }}
              tooltipPlacement="pointer"
              tooltipOffset={8}
              tooltipContent={
                hoveredRow() ? (
                  <View class={buildPlotTooltipClass()}>
                    <Text class="text-xs font-medium text-popover-foreground">
                      {hoveredRow()?.label}
                    </Text>
                    <Text class="text-xs text-muted-foreground tabular-nums">
                      {hoveredRow()?.limit !== null
                        ? `${hoveredRow()?.valueLabel} (${t("ui.plot.usedOfLimit", {
                            used: hoveredRow()?.used ?? 0,
                            limit: hoveredRow()?.limit ?? 0,
                          })})`
                        : hoveredRow()?.valueLabel}
                    </Text>
                    {hoveredRow()?.detail ? (
                      <Text class="text-xs text-muted-foreground">
                        {hoveredRow()?.detail}
                      </Text>
                    ) : null}
                  </View>
                ) : undefined
              }
              onHoverChange={({ index }) => hoveredIndex.set(index)}
              style={{ height: height() }}
              class="w-full"
            >
              <Grid ticks={4} />
              <Bar<ResolvedQuotaRow>
                value={(row) => row.plotValue}
                color={(row) => row.colorKey}
                cornerRadii={4}
                inactiveOpacity={0.55}
              />
              <PlotAxis
                placement="bottom"
                ticks={isHorizontal ? 4 : currentRows.length}
                format={(value) => {
                  if (isHorizontal) {
                    return hasPercentageScale()
                      ? t("ui.plot.percentValue", { percent: Math.round(value) })
                      : String(Math.round(value));
                  }
                  return currentRows[Math.round(value)]?.label ?? null;
                }}
              />
              <PlotAxis
                placement="left"
                ticks={isHorizontal ? currentRows.length : 4}
                format={(value) => {
                  if (isHorizontal) {
                    return currentRows[Math.round(value)]?.label ?? null;
                  }
                  return hasPercentageScale()
                    ? t("ui.plot.percentValue", { percent: Math.round(value) })
                    : String(Math.round(value));
                }}
              />
            </Plot>
          </View>
        );
      }}
    </View>
  );
}

/** Gauge diameter presets for [`QuotaGauge`]. */
export type QuotaGaugeSize = "sm" | "md" | "lg";

const GAUGE_DIAMETER: Record<QuotaGaugeSize, number> = {
  sm: 96,
  md: 132,
  lg: 168,
};

const GAUGE_START_ANGLE = -0.75 * Math.PI;
const GAUGE_END_ANGLE = 0.75 * Math.PI;
const GAUGE_SPAN = GAUGE_END_ANGLE - GAUGE_START_ANGLE;

/** Props for the semantic [`QuotaGauge`] arc indicator. */
export interface QuotaGaugeProps {
  /** Current consumed value. */
  value: number;
  /** Maximum quota value. Defaults to `100`. */
  max?: number;
  /** Primary label displayed below or beneath the percentage readout. */
  label: string;
  /** Optional formatted center value text (defaults to rounded percent). */
  valueText?: string;
  /** Optional secondary caption (e.g. reset window or status hint). */
  subtitle?: string;
  /** Explicitly render unavailable / empty state track (`—`). */
  empty?: boolean;
  /** Size preset (`sm` 96pt, `md` 132pt, `lg` 168pt). Defaults to `"md"`. */
  size?: QuotaGaugeSize;
  /** Optional semantic tone override. */
  tone?: PlotTone;
  /** Warning ratio threshold. Defaults to `0.8`. */
  warningThreshold?: number;
  /** Critical ratio threshold. Defaults to `0.95`. */
  criticalThreshold?: number;
  /** Optional reduced-motion override for previews and tests. */
  reducedMotion?: boolean;
  /** Optional accessible label describing the gauge. */
  accessibilityLabel?: string;
  /** Optional stable test identifier. */
  testID?: string;
  /** Optional layout-only classes for the wrapper container. */
  class?: string;
}

/**
 * Semantic arc gauge built with `Plot` + `Arc` for Usage report progress
 * rings. Honors warning/critical tokens, empty states, and reduced motion.
 */
export function QuotaGauge(props: QuotaGaugeProps): JSX.Element {
  const reduced = () => effectiveReducedMotion(props.reducedMotion);
  const diameter = () => GAUGE_DIAMETER[props.size ?? "md"];
  const isEmpty = () => Boolean(props.empty) || !Number.isFinite(props.value);
  const safeMax = () => {
    const raw = props.max ?? 100;
    return Number.isFinite(raw) && raw > 0 ? raw : 100;
  };
  const ratio = () => (isEmpty() ? 0 : Math.max(0, props.value / safeMax()));
  const clampedRatio = () => Math.min(1, ratio());
  const severity = () => {
    if (isEmpty()) return "default";
    if (props.tone === "critical") return "critical";
    if (props.tone === "warning") return "warning";
    return resolveUsageRatioTone(
      ratio(),
      props.warningThreshold ?? DEFAULT_USAGE_WARNING_THRESHOLD,
      props.criticalThreshold ?? DEFAULT_USAGE_CRITICAL_THRESHOLD,
    );
  };
  const arcToken = (): PlotColorToken => {
    if (props.tone) return resolvePlotToneToken(props.tone, 0);
    if (severity() === "critical") return "destructive";
    if (severity() === "warning") return "warning";
    return "chart-1";
  };
  const displayValue = () => {
    if (isEmpty()) return t("ui.plot.noValue");
    return props.valueText ?? t("ui.plot.percentValue", { percent: Math.round(ratio() * 100) });
  };
  const sweepEnd = () => GAUGE_START_ANGLE + GAUGE_SPAN * clampedRatio();

  return (
    <View
      testID={props.testID}
      role="group"
      accessibilityLabel={
        props.accessibilityLabel ?? `${props.label}: ${displayValue()}`
      }
      class={`items-center gap-1.5 ${props.class ?? ""}`}
    >
      <View
        class="relative items-center justify-center"
        style={{ width: diameter(), height: diameter() }}
      >
        <Plot
          data={[{ value: clampedRatio() }]}
          interactive={false}
          reducedMotion={reduced()}
          accessibilityLabel={props.accessibilityLabel ?? t("ui.plot.quotaGaugeLabel")}
          accessibilityValue={{
            min: 0,
            max: 100,
            now: isEmpty() ? null : Math.round(ratio() * 100),
            text: `${props.label}: ${displayValue()}`,
          }}
          style={{ width: diameter(), height: diameter() }}
        >
          <Arc
            startAngle={GAUGE_START_ANGLE}
            endAngle={GAUGE_END_ANGLE}
            innerRadius="74%"
            outerRadius="96%"
            cornerRadius={5}
            class="fill-muted"
          />
          {() =>
            !isEmpty() && clampedRatio() > 0 ? (
              <Arc
                startAngle={GAUGE_START_ANGLE}
                endAngle={sweepEnd()}
                innerRadius="74%"
                outerRadius="96%"
                cornerRadius={5}
                colorToken={arcToken()}
              />
            ) : null
          }
        </Plot>

        <View class="pointer-events-none absolute inset-0 items-center justify-center px-2">
          <Text
            class={`font-semibold tabular-nums ${
              props.size === "sm" ? "text-sm" : "text-lg"
            } ${
              isEmpty()
                ? "text-muted-foreground"
                : severity() === "critical"
                  ? "text-destructive"
                  : severity() === "warning"
                    ? "text-warning"
                    : "text-foreground"
            }`}
          >
            {displayValue()}
          </Text>
          <Text class="text-center text-xs text-muted-foreground">
            {props.label}
          </Text>
        </View>
      </View>

      {() => {
        if (severity() === "critical") {
          return (
            <Badge variant="destructive" size="sm">
              {t("ui.plot.criticalBadge")}
            </Badge>
          );
        }
        if (severity() === "warning") {
          return (
            <Badge variant="warning" size="sm">
              {t("ui.plot.warningBadge")}
            </Badge>
          );
        }
        return null;
      }}

      {() =>
        props.subtitle ? (
          <Text class="text-center text-xs text-muted-foreground">
            {props.subtitle}
          </Text>
        ) : null
      }
    </View>
  );
}

/** Single x/y datum in a [`UsageSeries`]. */
export interface UsageDataPoint {
  /** Axis category label (e.g. `"Mon"`, `"12:00"`). */
  label: string;
  /** Numeric value at this point. */
  value: number;
  /** Optional formatted string shown in tooltips. */
  valueLabel?: string;
}

/** Named data series plotted by [`UsageDistributionChart`]. */
export interface UsageSeries {
  /** Stable series identifier. */
  id: string;
  /** Display name rendered in legends and tooltips. */
  label: string;
  /** Ordered series points. */
  points: UsageDataPoint[];
  /** Optional semantic color token override (defaults to `chart-1`..`chart-5`). */
  colorToken?: PlotColorToken;
}

/** Visualization variant supported by [`UsageDistributionChart`]. */
export type UsageDistributionVariant = "area" | "line" | "bar";

/** Props for the semantic [`UsageDistributionChart`] component. */
export interface UsageDistributionChartProps {
  /** One or more named usage series. Empty array renders the empty state. */
  series: UsageSeries[];
  /** Mark style: `"area"`, `"line"`, or `"bar"`. Defaults to `"area"`. */
  variant?: UsageDistributionVariant;
  /** Plot height in points. Defaults to `196`. */
  height?: number;
  /** Optional value formatter for y-axis ticks and tooltips. */
  formatValue?: (value: number) => string;
  /** Optional custom empty state title. */
  emptyTitle?: string;
  /** Optional custom empty state description. */
  emptyDescription?: string;
  /** Show interactive semantic legend chips above the plot. Defaults to `true`. */
  showLegend?: boolean;
  /** Optional reduced-motion override for previews and tests. */
  reducedMotion?: boolean;
  /** Optional accessible label describing the chart. */
  accessibilityLabel?: string;
  /** Optional hover callback receiving the hovered point label (or `null`). */
  onHoverPointChange?: (event: { index: number | null; label: string | null }) => void;
  /** Optional stable test identifier. */
  testID?: string;
  /** Optional layout-only classes for the wrapper container. */
  class?: string;
}

interface AlignedDistributionRow {
  index: number;
  label: string;
  values: number[];
  valueLabels: (string | null)[];
}

function alignSeriesRows(series: UsageSeries[]): AlignedDistributionRow[] {
  const maxLen = Math.max(...series.map((s) => s.points.length), 0);
  if (maxLen === 0) return [];
  const rows: AlignedDistributionRow[] = [];
  for (let i = 0; i < maxLen; i += 1) {
    const firstWithLabel = series.find((s) => s.points[i]?.label);
    rows.push({
      index: i,
      label: firstWithLabel?.points[i]?.label ?? String(i + 1),
      values: series.map((s) => s.points[i]?.value ?? 0),
      valueLabels: series.map((s) => s.points[i]?.valueLabel ?? null),
    });
  }
  return rows;
}

/**
 * Semantic multi-series trend and distribution chart supporting area, line,
 * and grouped bar views over `nsh/base/plot`. Colors strictly follow
 * `chart-1`..`chart-5`, `muted-foreground`, and `border` tokens.
 */
export function UsageDistributionChart(props: UsageDistributionChartProps): JSX.Element {
  const hoveredIndex = signal<number | null>(null);
  const reduced = () => effectiveReducedMotion(props.reducedMotion);
  const variant = () => props.variant ?? "area";
  const height = () => props.height ?? 196;
  const activeSeries = () => props.series.filter((s) => s.points.length > 0);
  const rows = () => alignSeriesRows(activeSeries());
  const formatVal = (val: number) =>
    props.formatValue ? props.formatValue(val) : String(Math.round(val * 10) / 10);

  const seriesToken = (s: UsageSeries, idx: number): PlotColorToken =>
    s.colorToken ?? resolvePlotToneToken("series", idx);

  const peakValue = () => {
    const allValues = rows().flatMap((r) => r.values);
    if (allValues.length === 0) return 100;
    const peak = Math.max(...allValues, 0);
    return peak > 0 ? Math.ceil(peak * 1.15) : 100;
  };

  return (
    <View class={`gap-2 ${props.class ?? ""}`}>
      {() => {
        const list = activeSeries();
        if (list.length === 0 || props.showLegend === false) return null;
        return (
          <View
            role="group"
            accessibilityLabel={t("ui.plot.legendLabel")}
            class="flex-row flex-wrap items-center gap-3"
          >
            {list.map((s, idx) => (
              <View class="flex-row items-center gap-1.5">
                <View
                  class={`size-2.5 rounded-full ${resolvePlotSeriesClass(
                    seriesToken(s, idx),
                    "bg",
                  )}`}
                />
                <Text class="text-xs text-muted-foreground">{s.label}</Text>
              </View>
            ))}
          </View>
        );
      }}

      {() => {
        const list = activeSeries();
        const currentRows = rows();
        if (list.length === 0 || currentRows.length === 0) {
          return (
            <View
              testID={props.testID}
              class="min-h-44 items-center justify-center rounded-(--radius) border border-border bg-muted/30"
            >
              <Empty
                icon="info"
                title={props.emptyTitle ?? t("ui.plot.emptyTitle")}
                description={props.emptyDescription ?? t("ui.plot.emptyDescription")}
              />
            </View>
          );
        }

        const currentVariant = variant();
        const domainMax = peakValue();
        const hoveredRow = () => {
          const idx = hoveredIndex();
          return idx !== null ? currentRows[idx] ?? null : null;
        };

        return (
          <View class="w-full pb-7 pl-11 pr-3 pt-2">
            <Plot<AlignedDistributionRow>
              testID={props.testID}
              data={currentRows}
              xScale={
                currentVariant === "bar"
                  ? { type: "band", paddingInner: 0.24, paddingOuter: 0.12, groupPadding: 0.14 }
                  : { type: "point" }
              }
              yScale={{ type: "linear", domain: [0, domainMax] }}
              reducedMotion={reduced()}
              accessibilityLabel={props.accessibilityLabel ?? t("ui.plot.distributionLabel")}
              accessibilityValue={{
                min: 0,
                max: domainMax,
                now: hoveredRow()?.values[0] ?? null,
                text: hoveredRow()
                  ? `${hoveredRow()?.label}: ${list
                      .map((s, idx) => `${s.label} ${formatVal(hoveredRow()?.values[idx] ?? 0)}`)
                      .join(", ")}`
                  : list.map((s) => s.label).join(", "),
              }}
              tooltipPlacement="top"
              tooltipOffset={6}
              tooltipContent={
                hoveredRow() ? (
                  <View class={`gap-1 ${buildPlotTooltipClass()}`}>
                    <Text class="text-xs font-medium text-popover-foreground">
                      {hoveredRow()?.label}
                    </Text>
                    {list.map((s, idx) => {
                      const raw = hoveredRow()?.values[idx] ?? 0;
                      const formatted = hoveredRow()?.valueLabels[idx] ?? formatVal(raw);
                      return (
                        <View class="flex-row items-center justify-between gap-3">
                          <View class="flex-row items-center gap-1.5">
                            <View
                              class={`size-2 rounded-full ${resolvePlotSeriesClass(
                                seriesToken(s, idx),
                                "bg",
                              )}`}
                            />
                            <Text class="text-xs text-muted-foreground">{s.label}</Text>
                          </View>
                          <Text class="text-xs font-medium text-popover-foreground tabular-nums">
                            {formatted}
                          </Text>
                        </View>
                      );
                    })}
                  </View>
                ) : undefined
              }
              onHoverChange={({ index }) => {
                hoveredIndex.set(index);
                const label = index !== null ? currentRows[index]?.label ?? null : null;
                props.onHoverPointChange?.({ index, label });
              }}
              style={{ height: height() }}
              class="w-full"
            >
              <Grid ticks={4} />
              {currentVariant === "bar"
                ? list.map((s, idx) => (
                    <Bar<AlignedDistributionRow>
                      value={(row) => row.values[idx] ?? 0}
                      color={() => seriesToken(s, idx)}
                      cornerRadii={{ topLeft: 3, topRight: 3 }}
                      inactiveOpacity={0.5}
                    />
                  ))
                : null}
              {currentVariant === "area"
                ? list.map((s, idx) => (
                    <Area<AlignedDistributionRow>
                      y1={(row) => row.values[idx] ?? 0}
                      y0={0}
                      curve="natural"
                      color={() => seriesToken(s, idx)}
                      hoverDotClass="hidden"
                      style={{ opacity: 0.18 }}
                    />
                  ))
                : null}
              {currentVariant === "area" || currentVariant === "line"
                ? list.map((s, idx) => (
                    <Line<AlignedDistributionRow>
                      y={(row) => row.values[idx] ?? 0}
                      curve="natural"
                      color={() => seriesToken(s, idx)}
                      style={{ strokeWidth: 2 }}
                    />
                  ))
                : null}
              <PlotAxis
                placement="bottom"
                ticks={Math.min(currentRows.length, 7)}
                format={(value) => currentRows[Math.round(value)]?.label ?? null}
              />
              <PlotAxis
                placement="left"
                ticks={4}
                format={(value) => formatVal(value)}
              />
            </Plot>
          </View>
        );
      }}
    </View>
  );
}

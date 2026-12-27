import type { JSX } from "nsh";
import {
  Arc as BaseArc,
  Area as BaseArea,
  Bar as BaseBar,
  Dot as BaseDot,
  Grid as BaseGrid,
  Line as BaseLine,
  Pie as BasePie,
  Plot as BasePlot,
  PlotAppearScope as BasePlotAppearScope,
  PlotAxis as BasePlotAxis,
  PlotLabel as BasePlotLabel,
  Rule as BaseRule,
  type ArcProps as BaseArcProps,
  type AreaProps as BaseAreaProps,
  type AxisLabelPlacement,
  type AxisPlacement,
  type BarCornerRadii,
  type BarProps as BaseBarProps,
  type ColorScale,
  type Curve,
  type DotProps as BaseDotProps,
  type GridProps as BaseGridProps,
  type LinearScale,
  type LineProps as BaseLineProps,
  type OrdinalScale,
  type PieProps as BasePieProps,
  type PlotAccessibilityValue,
  type PlotAppearScopeProps,
  type PlotAxisProps as BasePlotAxisProps,
  type PlotLabelProps as BasePlotLabelProps,
  type PlotMotion,
  type PlotProps as BasePlotProps,
  type PlotText,
  type PlotTextAlign,
  type RadiusScale,
  type RuleProps as BaseRuleProps,
  type Scale,
  type TooltipPlacement,
  type ValueScale,
} from "nsh/base/plot";
import { t } from "nsh/i18n";
import { effectiveReducedMotion } from "../controls/styles";
import {
  buildPlotAxisLabelClass,
  buildPlotAxisLineClass,
  buildPlotAxisTickClass,
  buildPlotCrossLineClass,
  buildPlotGridClass,
  buildPlotHoverDotClass,
  buildPlotMotion,
  buildPlotSemanticColorScale,
  PLOT_FOCUS_CLASS,
  resolvePlotSeriesClass,
  type PlotColorToken,
} from "./styles";

export type {
  AxisLabelPlacement,
  AxisPlacement,
  BarCornerRadii,
  ColorScale,
  Curve,
  LinearScale,
  OrdinalScale,
  PlotAccessibilityValue,
  PlotAppearScopeProps,
  PlotMotion,
  PlotText,
  PlotTextAlign,
  RadiusScale,
  Scale,
  TooltipPlacement,
  ValueScale,
};

/**
 * Shared Lyrel `Plot` wrapper (`src/ui/` 1:1 boundary over `nsh/base/plot`).
 * Applies semantic motion tokens with reduced-motion degradation, focus ring
 * tokens, default semantic cross line and hover dot classes, and a localized
 * accessible name.
 */
export interface PlotProps<T = any> extends BasePlotProps<T> {
  /** Optional reduced-motion override for previews and tests. */
  reducedMotion?: boolean;
}

export function Plot<T = any>(props: PlotProps<T>): JSX.Element {
  const effectiveMotion = () => {
    if (props.motion !== undefined) return props.motion;
    return buildPlotMotion(effectiveReducedMotion(props.reducedMotion));
  };

  return (
    <BasePlot
      {...props}
      motion={effectiveMotion()}
      colorScale={props.colorScale !== undefined ? props.colorScale : buildPlotSemanticColorScale()}
      accessibilityLabel={props.accessibilityLabel ?? t("ui.plot.defaultLabel")}
      crossLineClass={props.crossLineClass ?? buildPlotCrossLineClass()}
      dotClass={props.dotClass ?? buildPlotHoverDotClass()}
      class={`${PLOT_FOCUS_CLASS} ${props.class ?? ""}`}
    />
  );
}

/** Shared pass-through of `PlotAppearScope` so feature code never imports `nsh/base/plot`. */
export function PlotAppearScope(props: PlotAppearScopeProps): JSX.Element {
  return <BasePlotAppearScope {...props} />;
}

/** Styled semantic axis wrapper defaulting to `muted-foreground` labels and `border` lines. */
export interface PlotAxisProps extends BasePlotAxisProps {
  /** Show tick marks along the axis edge. Defaults to `false`. */
  showTicks?: boolean;
  /** Show the axis domain line along the edge. Defaults to `true`. */
  showLine?: boolean;
}

export function PlotAxis(props: PlotAxisProps): JSX.Element {
  const placement = () => props.placement ?? "bottom";
  const tickClass = () => {
    if (props.tickClass !== undefined) return props.tickClass;
    return props.showTicks ? buildPlotAxisTickClass(placement()) : null;
  };
  const lineClass = () => {
    if (props.lineClass !== undefined) return props.lineClass;
    if (props.showLine === false) return null;
    const isVertical = placement() === "left" || placement() === "right";
    return `${isVertical ? "w-px" : "h-px"} ${buildPlotAxisLineClass()}`;
  };

  return (
    <BasePlotAxis
      {...props}
      labelClass={props.labelClass ?? buildPlotAxisLabelClass()}
      tickClass={tickClass()}
      lineClass={lineClass()}
    />
  );
}

/** Styled semantic `PlotLabel` wrapper defaulting to `muted-foreground` tabular text. */
export type PlotLabelProps = BasePlotLabelProps;

export function PlotLabel(props: PlotLabelProps): JSX.Element {
  return (
    <BasePlotLabel
      {...props}
      class={`text-xs text-muted-foreground tabular-nums ${props.class ?? ""}`}
    />
  );
}

/** Styled semantic `Grid` wrapper defaulting to `stroke-border`. */
export type GridProps = BaseGridProps;

export function Grid(props: GridProps): JSX.Element {
  return (
    <BaseGrid
      {...props}
      class={props.class ?? buildPlotGridClass()}
    />
  );
}

/** Styled semantic `Bar` mark wrapper defaulting to `chart-1` unless `color` or `class` is set. */
export interface BarProps<T = any> extends BaseBarProps<T> {
  /** Optional semantic color token when not using data-driven `color`. */
  colorToken?: PlotColorToken;
}

export function Bar<T = any>(props: BarProps<T>): JSX.Element {
  const resolvedClass = () => {
    if (props.class !== undefined) return props.class;
    if (props.color) return undefined;
    return resolvePlotSeriesClass(props.colorToken ?? "chart-1", "fill");
  };

  return <BaseBar {...props} class={resolvedClass()} />;
}

/** Styled semantic `Line` mark wrapper defaulting to `stroke-chart-1` unless `color` or `class` is set. */
export interface LineProps<T = any> extends BaseLineProps<T> {
  /** Optional semantic color token when not using data-driven `color`. */
  colorToken?: PlotColorToken;
}

export function Line<T = any>(props: LineProps<T>): JSX.Element {
  const resolvedClass = () => {
    if (props.class !== undefined) return props.class;
    if (props.color) return undefined;
    return resolvePlotSeriesClass(props.colorToken ?? "chart-1", "stroke");
  };

  return <BaseLine {...props} class={resolvedClass()} />;
}

/** Styled semantic `Area` mark wrapper defaulting to `fill-chart-1` unless `color` or `class` is set. */
export interface AreaProps<T = any> extends BaseAreaProps<T> {
  /** Optional semantic color token when not using data-driven `color`. */
  colorToken?: PlotColorToken;
}

export function Area<T = any>(props: AreaProps<T>): JSX.Element {
  const resolvedClass = () => {
    if (props.class !== undefined) return props.class;
    if (props.color) return undefined;
    return resolvePlotSeriesClass(props.colorToken ?? "chart-1", "fill");
  };

  return <BaseArea {...props} class={resolvedClass()} />;
}

/** Styled semantic `Arc` mark wrapper defaulting to `fill-chart-1`. */
export interface ArcProps extends BaseArcProps {
  /** Optional semantic color token for the arc fill. */
  colorToken?: PlotColorToken;
}

export function Arc(props: ArcProps): JSX.Element {
  return (
    <BaseArc
      {...props}
      class={props.class ?? resolvePlotSeriesClass(props.colorToken ?? "chart-1", "fill")}
    />
  );
}

/** Styled semantic `Pie` mark wrapper using `card` strokes and `muted-foreground` labels. */
export type PieProps<T = any> = BasePieProps<T>;

export function Pie<T = any>(props: PieProps<T>): JSX.Element {
  return (
    <BasePie
      {...props}
      labelClass={props.labelClass ?? "text-xs text-muted-foreground tabular-nums"}
      labelLineClass={props.labelLineClass ?? "stroke-border"}
    />
  );
}

/** Styled semantic `Dot` mark wrapper defaulting to `fill-chart-1`. */
export interface DotProps<T = any> extends BaseDotProps<T> {
  /** Optional semantic color token when not using data-driven `color`. */
  colorToken?: PlotColorToken;
}

export function Dot<T = any>(props: DotProps<T>): JSX.Element {
  const resolvedClass = () => {
    if (props.class !== undefined) return props.class;
    if (props.color) return undefined;
    return resolvePlotSeriesClass(props.colorToken ?? "chart-1", "fill");
  };

  return <BaseDot {...props} class={resolvedClass()} />;
}

/** Styled semantic `Rule` mark wrapper defaulting to `stroke-border`. */
export interface RuleProps<T = any> extends BaseRuleProps<T> {
  /** Optional semantic color token when not using data-driven `color`. */
  colorToken?: PlotColorToken;
}

export function Rule<T = any>(props: RuleProps<T>): JSX.Element {
  const resolvedClass = () => {
    if (props.class !== undefined) return props.class;
    if (props.color) return undefined;
    return resolvePlotSeriesClass(props.colorToken ?? "border", "stroke");
  };

  return <BaseRule {...props} class={resolvedClass()} />;
}

import type { JSX } from "nsh";
import {
  DiffView as BaseDiffView,
  type DiffAnnotation,
  type DiffChange,
  type DiffDecoration,
  type DiffExpand,
  type DiffFile,
  type DiffFileStatus,
  type DiffHunk,
  type DiffHunkBounds,
  type DiffIndicators,
  type DiffInline,
  type DiffLayout,
  type DiffLine,
  type DiffLineRange,
  type DiffRevealOptions,
  type DiffSeparator,
  type DiffSide,
  type DiffStats,
  type DiffStatsOptions,
  type DiffViewClasses,
  type DiffViewProps as BaseDiffViewProps,
  type DiffViewRef,
  type DiffViewStyles,
  type DiffVisibleLines,
  type DiffVisibleRange,
} from "nsh/base";
import { t } from "nsh/i18n";
import { effectiveReducedMotion } from "../controls/styles";

export type {
  DiffAnnotation,
  DiffChange,
  DiffDecoration,
  DiffExpand,
  DiffFile,
  DiffFileStatus,
  DiffHunk,
  DiffHunkBounds,
  DiffIndicators,
  DiffInline,
  DiffLayout,
  DiffLine,
  DiffLineRange,
  DiffRevealOptions,
  DiffSeparator,
  DiffSide,
  DiffStats,
  DiffStatsOptions,
  DiffViewClasses,
  DiffViewRef,
  DiffViewStyles,
  DiffVisibleLines,
  DiffVisibleRange,
};

/**
 * Props for the shared Lyrel `DiffView` control (`src/ui/` 1:1 wrapper over
 * `nsh/base` `DiffView`).
 *
 * Enforces `DESIGN.md` red lines:
 * - Every diff part uses semantic theme tokens (`diff-add`,
 *   `diff-add-foreground`, `diff-remove`, `diff-remove-foreground`, surfaces,
 *   borders, and focus rings) with zero raw colors.
 * - Transitions respect `reduceMotion` (or explicit `reducedMotion` override).
 * - Exposes a localized default accessible name when none is provided.
 */
export interface DiffViewProps extends BaseDiffViewProps {
  /** Optional reduced-motion override for previews and tests. */
  reducedMotion?: boolean;
}

/**
 * Builds semantic token default classes for all `DiffView` parts.
 * Adjusts `indicatorAdded` / `indicatorDeleted` depending on whether change
 * indicators are rendered as gutter bars (`"bars"`) or `+`/`−` text (`"classic"`).
 */
export function buildDefaultDiffViewClasses(
  indicators: DiffIndicators = "bars",
  reduced: boolean = false,
): DiffViewClasses {
  const indicatorAdded =
    indicators === "classic"
      ? "text-diff-add-foreground font-medium"
      : indicators === "none"
        ? undefined
        : "bg-diff-add-foreground";
  const indicatorDeleted =
    indicators === "classic"
      ? "text-diff-remove-foreground font-medium"
      : indicators === "none"
        ? undefined
        : "bg-diff-remove-foreground";

  return {
    side: "bg-card text-card-foreground",
    gutter: "bg-muted/40 border-r border-border",
    lineNumber: "text-muted-foreground tabular-nums",
    lineNumberAdded: "bg-diff-add/70 text-diff-add-foreground tabular-nums",
    lineNumberDeleted: "bg-diff-remove/70 text-diff-remove-foreground tabular-nums",
    content: "bg-card text-card-foreground",
    line: "text-card-foreground",
    lineAdded: "bg-diff-add/55",
    lineDeleted: "bg-diff-remove/55",
    filler: "bg-muted/45",
    wordAdded: "bg-diff-add text-diff-add-foreground font-medium rounded-sm",
    wordDeleted: "bg-diff-remove text-diff-remove-foreground font-medium rounded-sm",
    indicatorAdded,
    indicatorDeleted,
    separator: "bg-muted text-muted-foreground border-y border-border",
    hunkActions: reduced
      ? "bg-popover border border-border rounded-(--radius)"
      : "bg-popover border border-border rounded-(--radius) transition-opacity duration-120",
    lineSelected: "bg-primary/15",
    annotation: "bg-card border-y border-border",
    addAnnotation: reduced
      ? "text-primary"
      : "text-primary transition-opacity duration-120",
    fileHeader: "bg-secondary text-secondary-foreground border-y border-border",
  };
}

function DiffViewImpl(props: DiffViewProps): JSX.Element {
  const reduced = () => effectiveReducedMotion(props.reducedMotion);
  const resolvedIndicators = (): DiffIndicators => props.indicators ?? "bars";
  const mergedClasses = (): DiffViewClasses => ({
    ...buildDefaultDiffViewClasses(resolvedIndicators(), reduced()),
    ...(props.classes ?? {}),
  });

  return (
    <BaseDiffView
      ref={props.ref}
      testID={props.testID}
      oldValue={props.oldValue}
      newValue={props.newValue}
      patch={props.patch}
      language={props.language}
      ignoreWhitespace={props.ignoreWhitespace}
      layout={props.layout ?? "split"}
      inline={props.inline ?? "word"}
      indicators={resolvedIndicators()}
      contextLines={props.contextLines}
      expandAll={props.expandAll}
      lineNumbers={props.lineNumbers}
      background={props.background}
      fontFamily={props.fontFamily}
      fontSize={props.fontSize}
      lineHeight={props.lineHeight}
      renderSeparator={props.renderSeparator}
      renderHunkActions={props.renderHunkActions}
      classes={mergedClasses()}
      styles={props.styles}
      softWrap={props.softWrap}
      contentInset={props.contentInset}
      selectLineOnPress={props.selectLineOnPress}
      annotations={props.annotations}
      renderAnnotation={props.renderAnnotation}
      renderAddAnnotation={props.renderAddAnnotation}
      renderFileHeader={props.renderFileHeader}
      decorations={props.decorations}
      highlighting={props.highlighting}
      onChange={props.onChange}
      onLineNumberPress={props.onLineNumberPress}
      onStatsChange={props.onStatsChange}
      onLineSelectionChange={props.onLineSelectionChange}
      onFileToggle={props.onFileToggle}
      onScroll={props.onScroll}
      onHunkBoundsChange={props.onHunkBoundsChange}
      onVisibleRangeChange={props.onVisibleRangeChange}
      focusable={props.focusable}
      onFocusIn={props.onFocusIn}
      onFocusOut={props.onFocusOut}
      role={props.role}
      accessibilityLabel={props.accessibilityLabel ?? t("code.diff.accessibilityLabel")}
      accessibilityHint={props.accessibilityHint}
      accessibilityState={props.accessibilityState}
      accessible={props.accessible}
      style={props.style}
      class={`rounded-(--radius) border border-border bg-card focus-visible:ring-2 focus-visible:ring-ring ${
        reduced() ? "" : "transition-colors duration-120"
      } ${props.class ?? ""}`}
    />
  );
}

/**
 * Shared 1:1 wrapper around `nsh/base` `DiffView` with semantic diff tokens
 * and static `DiffView.stats(...)` preserved.
 * Feature panels must import `DiffView` from `src/ui/` instead of `nsh/base`.
 */
export const DiffView: ((props: DiffViewProps) => JSX.Element) & {
  stats: typeof BaseDiffView.stats;
} = Object.assign(DiffViewImpl, {
  stats: BaseDiffView.stats,
});

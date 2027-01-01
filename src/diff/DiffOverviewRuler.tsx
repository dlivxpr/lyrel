import { View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { Button, type DiffHunkBounds } from "../ui";

export interface DiffOverviewRulerProps {
  /** Hunk bounding boxes reported by `DiffView.onHunkBoundsChange` / `hunkBounds()`. */
  hunkBounds: readonly DiffHunkBounds[];
  /** Total scrollable content height reported by `DiffView.onScroll`. */
  contentHeight: number;
  /** Currently visible viewport height reported by `DiffView.onScroll`. */
  viewportHeight: number;
  /** Current vertical scroll offset reported by `DiffView.onScroll`. */
  scrollY: number;
  /** Optional index of the active/current hunk. */
  activeHunkIndex?: number | null;
  /** Hunk status decisions recorded by Revert/Accept actions. */
  hunkDecisions?: Readonly<Record<string, "reverted" | "accepted">>;
  /** Invoked when a hunk marker is pressed to jump via `goToHunk(index)`. */
  onJumpToHunk: (index: number) => void;
  /** Optional reduced-motion override. */
  reducedMotion?: boolean;
  /** Optional stable test identifier. */
  testID?: string;
}

/**
 * Slim `hunkBounds`-driven overview ruler beside `DiffView`.
 * Displays clickable proportional color bars for every hunk plus a subtle
 * viewport position thumb on a borderless 10px track.
 */
export function DiffOverviewRuler(props: DiffOverviewRulerProps): JSX.Element {
  const safeContentHeight = () => {
    const reported = props.contentHeight;
    if (reported > 0) return reported;
    let maxBottom = 0;
    for (const h of props.hunkBounds) {
      const bottom = h.bounds.origin.y + h.bounds.size.height;
      if (bottom > maxBottom) maxBottom = bottom;
    }
    return maxBottom > 0 ? maxBottom : 1;
  };

  return (
    <View
      testID={props.testID ?? "diff-overview-ruler"}
      role="region"
      accessibilityLabel={t("diffReview.overviewRulerLabel")}
      class="relative w-2.5 shrink-0 self-stretch overflow-hidden"
    >
      {() => {
        const total = safeContentHeight();
        const vpH = props.viewportHeight;
        if (vpH <= 0 || total <= 0) return null;
        const topPct = Math.max(0, Math.min(100, (props.scrollY / total) * 100));
        const heightPct = Math.max(6, Math.min(100 - topPct, (vpH / total) * 100));
        return (
          <View
            testID="diff-overview-viewport"
            class="pointer-events-none absolute left-0.5 right-0.5 rounded-full bg-foreground/10"
            style={{
              top: `${topPct}%`,
              height: `${heightPct}%`,
            }}
          />
        );
      }}

      {() => {
        const total = safeContentHeight();
        return props.hunkBounds.map((entry) => {
          const topPct = Math.max(
            0,
            Math.min(95, (entry.bounds.origin.y / total) * 100),
          );
          const heightPct = Math.max(
            3,
            Math.min(100 - topPct, (entry.bounds.size.height / total) * 100),
          );
          const isActive = props.activeHunkIndex === entry.index;
          const decision = props.hunkDecisions?.[String(entry.index)];
          const markerColor =
            decision === "reverted"
              ? "bg-diff-remove-foreground"
              : decision === "accepted"
                ? "bg-success"
                : isActive
                  ? "bg-primary"
                  : "bg-diff-add-foreground/80";

          return (
            <View
              style={{
                position: "absolute",
                left: 2,
                right: 2,
                top: `${topPct}%`,
                height: `${heightPct}%`,
                minHeight: 4,
              }}
            >
              <Button
                testID={`diff-ruler-hunk-${entry.index}`}
                variant="ghost"
                size="sm"
                hitSlop={6}
                reducedMotion={props.reducedMotion}
                accessibilityLabel={t("diffReview.hunkMarkLabel", {
                  index: entry.index + 1,
                })}
                class={`h-full w-full min-h-0 rounded-full p-0 ${markerColor}`}
                style={{ minHeight: 4 }}
                onPress={() => props.onJumpToHunk(entry.index)}
              />
            </View>
          );
        });
      }}
    </View>
  );
}

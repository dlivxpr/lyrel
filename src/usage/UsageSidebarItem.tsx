import { effect, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type { UsageReportEntryDto } from "lyrel-native";
import { hostsMirror } from "../components/directory_state";
import { Button, Icon, ProviderIcon, Skeleton } from "../ui";
import {
  formatUsageSourceName,
  pickPrimarySummaryMetric,
  resolveSidebarFoldLayout,
  resolveUsageStatusTone,
} from "./format";
import { projectUsageReports } from "./options";
import {
  openUsageModal,
  pinnedReportIds,
  selectPinnedSidebarReports,
  setSummaryLines,
  summaryLines,
  usageLoading,
  usageReports,
  usageDisplayMode,
  usageSetting,
  usageSidebarVisible,
} from "./store";

export interface UsageSidebarItemProps {
  /** Optional explicit width override (useful for responsive tests & fixtures). */
  availableWidth?: number;
  /** Optional override for live reports mirror. */
  reports?: readonly UsageReportEntryDto[];
  /** Optional override for loading state. */
  loading?: boolean;
  /** Optional override for host Check usage enabled flag. */
  enabled?: boolean;
  /** Optional override for pinned report IDs. */
  pinnedIds?: readonly string[];
  /** Optional override for memorized cold-start line count (`1 | 2`). */
  memorizedLines?: 1 | 2;
  /** Optional reduced-motion override for Skeleton animation. */
  reducedMotion?: boolean;
  /** Optional click handler (defaults to opening the route-less Usage modal). */
  onPress?: () => void;
  /** Optional stable test identifier. */
  testID?: string;
}

function meterFillClass(tone: "success" | "warning" | "destructive" | "info" | "muted"): string {
  switch (tone) {
    case "destructive":
      return "bg-destructive";
    case "warning":
      return "bg-warning";
    case "success":
      return "bg-success";
    case "info":
      return "bg-chart-1";
    case "muted":
      return "bg-muted-foreground";
  }
}

/**
 * Compact sidebar footer **Usage** summary item.
 * - Hidden when host **Check usage** (`usage.enabled`) is `false`.
 * - Cold-start renders `Skeleton` matching memorized `1 | 2` row height to prevent footer jump.
 * - Width-adaptively drops meters then labels (max 2 lines; concise **Usage** row when empty).
 * - Clicking ANY state opens the route-less Usage modal.
 */
export function UsageSidebarItem(props: UsageSidebarItemProps): JSX.Element | null {
  const measuredWidth = signal<number>(240);

  const isEnabled = () => props.enabled ?? usageSetting().enabled;
  const isLoading = () => props.loading ?? usageLoading();
  const allReports = () => props.reports ?? usageReports();
  const activePinnedIds = () => props.pinnedIds ?? pinnedReportIds();
  const activeWidth = () => props.availableWidth ?? measuredWidth();
  const memorized = () => props.memorizedLines ?? summaryLines();

  const visibleReports = () =>
    selectPinnedSidebarReports(
      projectUsageReports(allReports()),
      activePinnedIds(),
      false,
    );

  const fold = () => {
    const picked = visibleReports();
    if (picked.length === 0) {
      return { lines: 1 as const, showLabels: true, showMeters: false, maxVisibleItems: 0 };
    }
    return resolveSidebarFoldLayout(picked.length, activeWidth());
  };

  // Persist settled line count so the next cold start matches height with zero footer jump.
  effect(() => {
    if (!isEnabled()) return;
    if (isLoading() && allReports().length === 0) return;
    const picked = visibleReports();
    const nextLines: 1 | 2 = picked.length === 0 ? 1 : fold().lines;
    if (props.memorizedLines === undefined && nextLines !== summaryLines()) {
      queueMicrotask(() => setSummaryLines(nextLines));
    }
  });

  const handlePress = () => {
    if (props.onPress) {
      props.onPress();
    } else {
      const hostId =
        hostsMirror().find((h) => h.state === "connected")?.hostId ?? null;
      openUsageModal(hostId);
    }
  };

  return (
    <View
      onLayout={({ bounds }) => {
        if (props.availableWidth === undefined && bounds.size.width > 0) {
          measuredWidth.set(bounds.size.width);
        }
      }}
    >
      {() => {
        if (!isEnabled() || !usageSidebarVisible()) {
          return null;
        }

        const loadingCold = isLoading() && allReports().length === 0;
        if (loadingCold) {
          const lines = memorized();
          return (
            <Button
              testID={props.testID ?? "usage-sidebar-item"}
              variant="ghost"
              size="sm"
              class="min-h-8 w-full justify-start rounded-lg px-2 py-1 hover:bg-surface-sidebar-hover"
              accessibilityLabel={t("usage.sidebar.loadingLabel")}
              onPress={handlePress}
            >
              <View
                testID="usage-sidebar-skeleton"
                accessibilityDescription={`lines:${lines}`}
                class="w-full gap-1.5"
                style={{ minHeight: lines === 2 ? 40 : 20 }}
              >
                <View class="flex-row items-center gap-2">
                  <Skeleton
                    shape="circle"
                    size={14}
                    reducedMotion={props.reducedMotion}
                  />
                  <Skeleton
                    width={96}
                    height={12}
                    reducedMotion={props.reducedMotion}
                  />
                  <Skeleton
                    width={36}
                    height={12}
                    reducedMotion={props.reducedMotion}
                  />
                </View>
                {lines === 2 ? (
                  <View class="flex-row items-center gap-2">
                    <Skeleton
                      shape="circle"
                      size={14}
                      reducedMotion={props.reducedMotion}
                    />
                    <Skeleton
                      width={80}
                      height={12}
                      reducedMotion={props.reducedMotion}
                    />
                    <Skeleton
                      width={40}
                      height={12}
                      reducedMotion={props.reducedMotion}
                    />
                  </View>
                ) : null}
              </View>
            </Button>
          );
        }

        const picked = visibleReports();
        if (picked.length === 0) {
          return (
            <Button
              testID={props.testID ?? "usage-sidebar-item"}
              variant="ghost"
              size="sm"
              class="min-h-8 w-full justify-start rounded-lg px-2 py-1 hover:bg-surface-sidebar-hover"
              accessibilityLabel={t("usage.sidebar.openLabel")}
              onPress={handlePress}
            >
              <View
                testID="usage-sidebar-empty"
                class="flex-row items-center gap-2"
              >
                <Icon name="gauge" size="sm" tone="muted-foreground" />
                <Text class="text-xs font-medium text-muted-foreground">
                  {t("usage.sidebar.emptyLabel")}
                </Text>
              </View>
            </Button>
          );
        }

        const layout = fold();
        const shown = picked.slice(0, layout.maxVisibleItems || 2);

        return (
          <Button
            testID={props.testID ?? "usage-sidebar-item"}
            variant="ghost"
            size="sm"
            class="h-auto min-h-8 w-full justify-start rounded-lg px-2 py-1 hover:bg-surface-sidebar-hover"
            accessibilityLabel={t("usage.sidebar.openLabel")}
            onPress={handlePress}
          >
            <View
              testID="usage-sidebar-summary"
              accessibilityDescription={`lines:${layout.lines};labels:${layout.showLabels};meters:${layout.showMeters}`}
              class={
                layout.lines === 2
                  ? "w-full flex-col gap-1"
                  : "w-full flex-row items-center gap-2.5"
              }
            >
              {shown.map((report) => {
                const metric = pickPrimarySummaryMetric(report, usageDisplayMode());
                const sourceName = formatUsageSourceName(report);
                const shortName = report.accountLabel?.trim() || report.sourceLabel;
                const hasAlert =
                  report.status === "error" ||
                  report.status === "unavailable" ||
                  Boolean(report.refreshDeferred);
                const tone = resolveUsageStatusTone(
                  metric?.tone,
                  metric?.usedPct,
                );
                const valueText =
                  metric?.valueText ??
                  (report.status === "error"
                    ? t("usage.sidebar.errorBadge")
                    : report.refreshDeferred
                      ? t("usage.sidebar.deferredBadge")
                      : "—");

                return (
                  <View
                    testID={`usage-sidebar-entry-${report.id}`}
                    class="min-w-0 flex-1 flex-row items-center gap-1.5"
                  >
                    <ProviderIcon
                      provider={report.icon ?? report.sourceId}
                      size="sm"
                      tone="muted-foreground"
                      accessibilityLabel={sourceName}
                    />
                    {layout.showLabels ? (
                      <Text
                        testID={`usage-sidebar-label-${report.id}`}
                        class="max-w-14 shrink truncate text-xs text-muted-foreground"
                      >
                        {shortName}
                      </Text>
                    ) : null}
                    {hasAlert ? (
                      <Icon
                        name={
                          report.status === "error"
                            ? "alert-circle"
                            : "alert-triangle"
                        }
                        size="sm"
                        tone={
                          report.status === "error" ? "destructive" : "warning"
                        }
                      />
                    ) : null}
                    {layout.showMeters && metric?.usedPct != null ? (
                      <View
                        testID={`usage-sidebar-meter-${report.id}`}
                        class="h-1.5 min-w-6 flex-1 overflow-hidden rounded-full bg-muted"
                      >
                        <View
                          class={`h-full rounded-full ${meterFillClass(tone)}`}
                          style={{
                            width: `${Math.max(0, Math.min(100, metric.usedPct))}%`,
                          }}
                        />
                      </View>
                    ) : null}
                    <Text class="shrink-0 text-xs font-medium text-foreground tabular-nums">
                      {valueText}
                    </Text>
                  </View>
                );
              })}
            </View>
          </Button>
        );
      }}
    </View>
  );
}

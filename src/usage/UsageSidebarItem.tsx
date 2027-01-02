import { effect, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type { UsageReportEntryDto } from "lyrel-native";
import { hostsMirror } from "../store/workspace_catalog_store";
import { Button, Icon, ProviderIcon, Skeleton } from "../ui";
import {
  choosePinnedUsageLayout,
  estimatePinnedUsageWidths,
  resolvePinnedUsage,
  resolveUsageSidebarItem,
  SUMMARY_LINE_HEIGHT,
  SUMMARY_ROW_GAP,
  type PinnedUsageLayout,
  type PinnedUsageSource,
  type PinnedUsageValue,
  type UsagePin,
} from "./pinned";
import {
  openUsageModal,
  setSummaryLines,
  summaryLines,
  usageCardVisibility,
  usageDisplayMode,
  usageLoading,
  usagePins,
  usageReports,
  usageReportsSettled,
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
  /** Optional override for settled state. */
  settled?: boolean;
  /** Optional override for host Check usage enabled flag. */
  enabled?: boolean;
  /** Optional override for per-window/balance pins (`null` = source defaults). */
  pins?: readonly UsagePin[] | null;
  /** Optional override for card visibility map. */
  cardVisibility?: Readonly<Record<string, boolean>>;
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

function valueSuffix(value: PinnedUsageValue, layout: PinnedUsageLayout): string {
  if (layout === "labels" || layout === "meters") return value.shortLabel;
  if (layout === "compact") return value.compactLabel;
  return "";
}

function renderSourceItems(
  source: PinnedUsageSource,
  layout: PinnedUsageLayout,
  sourceIndex: number,
  wrapped: boolean,
): JSX.Element {
  return (
    <View
      testID={`usage-sidebar-entry-${source.key}`}
      class="shrink-0 flex-row items-center"
      style={{
        height: SUMMARY_LINE_HEIGHT,
        marginLeft: !wrapped && sourceIndex > 0 ? 12 : 0,
      }}
    >
      <View class="flex-row items-center gap-1">
        <ProviderIcon
          provider={source.icon ?? source.sourceId}
          size="sm"
          tone="muted-foreground"
          accessibilityLabel={source.sourceId}
        />
        {source.tag ? (
          <Text
            testID={`usage-sidebar-tag-${source.key}`}
            class="max-w-14 shrink truncate text-xs text-muted-foreground"
            style={{ lineHeight: SUMMARY_LINE_HEIGHT }}
          >
            {source.tag}
          </Text>
        ) : null}
        {source.hasError ? (
          <Icon
            name="triangle-alert"
            size="xs"
            tone="destructive"
            testID={`usage-sidebar-error-${source.key}`}
          />
        ) : null}
      </View>

      {source.values.map((value, valueIndex) => {
        const suffix = valueSuffix(value, layout);
        const meter = layout === "meters" ? value.meter : null;
        const leadGap = valueIndex === 0 ? 6 : 8;
        return (
          <View
            class="shrink-0 flex-row items-center"
            style={{ marginLeft: leadGap }}
          >
            {meter ? (
              <View
                testID={`usage-sidebar-meter-${source.key}-${value.key}`}
                class="h-1.5 w-5 shrink-0 overflow-hidden rounded-full bg-muted"
                style={{ marginRight: 4 }}
              >
                <View
                  class={`h-full rounded-full ${meterFillClass(meter.tone)}`}
                  style={{
                    width: `${Math.max(0, Math.min(100, meter.percent))}%`,
                  }}
                />
              </View>
            ) : null}
            <Text
              testID={`usage-sidebar-value-${value.key}`}
              class="shrink-0 text-xs font-medium text-foreground tabular-nums"
              style={{ lineHeight: SUMMARY_LINE_HEIGHT }}
            >
              {value.valueText}
              {suffix ? (
                <Text class="text-xs font-normal text-muted-foreground">
                  {` ${suffix}`}
                </Text>
              ) : null}
            </Text>
          </View>
        );
      })}
    </View>
  );
}

/**
 * Compact sidebar footer **Usage** summary item aligned with Paseo:
 * - Hidden when host **Check usage** (`usage.enabled`) or footer visibility is `false`.
 * - Auto-pins source `summary` windows when `usagePins() === null`.
 * - Uses Paseo's 5-tier width-adaptive layout: `meters` → `labels` → `compact` → `values` → `wrapped`.
 * - Clicking ANY state opens the route-less Usage modal.
 */
export function UsageSidebarItem(props: UsageSidebarItemProps): JSX.Element | null {
  const measuredWidth = signal<number>(240);

  const isEnabled = () => props.enabled ?? usageSetting().enabled;
  const isLoading = () => props.loading ?? usageLoading();
  const isSettled = () =>
    props.settled ??
    (props.reports !== undefined ? true : usageReportsSettled() || !isLoading());
  const allReports = () => props.reports ?? usageReports();
  const activePins = () => (props.pins !== undefined ? props.pins : usagePins());
  const activeVisibility = () => props.cardVisibility ?? usageCardVisibility();
  const activeWidth = () => props.availableWidth ?? measuredWidth();
  const memorized = () => props.memorizedLines ?? summaryLines();

  const resolvedSources = () =>
    resolvePinnedUsage(allReports(), activePins(), {
      displayMode: usageDisplayMode(),
      cardVisibility: activeVisibility(),
    });

  const itemState = () =>
    resolveUsageSidebarItem({
      hostPending: isLoading() && allReports().length === 0,
      reportsSettled: isSettled(),
      sources: resolvedSources(),
    });

  const chosenLayout = (): PinnedUsageLayout => {
    const sources = resolvedSources();
    if (sources.length === 0) return "labels";
    const widths = estimatePinnedUsageWidths(sources);
    return (
      choosePinnedUsageLayout({
        available: activeWidth(),
        labelsWidth: widths.labelsWidth,
        compactWidth: widths.compactWidth,
        valuesWidth: widths.valuesWidth,
        meterCount: widths.meterCount,
      }) ?? "labels"
    );
  };

  // Persist settled line count so the next cold start matches height with zero footer jump.
  effect(() => {
    if (!isEnabled()) return;
    const state = itemState();
    if (state.kind === "loading") return;
    const nextLines: 1 | 2 =
      state.kind === "summary" && chosenLayout() === "wrapped" ? 2 : 1;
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
          measuredWidth.set(Math.max(0, bounds.size.width - 16));
        }
      }}
    >
      {() => {
        if (!isEnabled() || !usageSidebarVisible()) {
          return null;
        }

        const state = itemState();
        if (state.kind === "loading") {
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
                class="w-full gap-1"
                style={{
                  minHeight:
                    lines === 2
                      ? 2 * SUMMARY_LINE_HEIGHT + SUMMARY_ROW_GAP
                      : SUMMARY_LINE_HEIGHT,
                }}
              >
                <View class="flex-row items-center gap-1.5" style={{ height: SUMMARY_LINE_HEIGHT }}>
                  <Skeleton shape="circle" size={14} reducedMotion={props.reducedMotion} />
                  <Skeleton width={20} height={6} reducedMotion={props.reducedMotion} />
                  <Skeleton width={28} height={10} reducedMotion={props.reducedMotion} />
                  <Skeleton shape="circle" size={14} reducedMotion={props.reducedMotion} />
                  <Skeleton width={20} height={6} reducedMotion={props.reducedMotion} />
                  <Skeleton width={28} height={10} reducedMotion={props.reducedMotion} />
                </View>
                {lines === 2 ? (
                  <View class="flex-row items-center gap-1.5" style={{ height: SUMMARY_LINE_HEIGHT }}>
                    <Skeleton shape="circle" size={14} reducedMotion={props.reducedMotion} />
                    <Skeleton width={20} height={6} reducedMotion={props.reducedMotion} />
                    <Skeleton width={28} height={10} reducedMotion={props.reducedMotion} />
                  </View>
                ) : null}
              </View>
            </Button>
          );
        }

        if (state.kind === "entry") {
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
                style={{ minHeight: SUMMARY_LINE_HEIGHT }}
              >
                <Icon name="gauge" size="sm" tone="muted-foreground" />
                <Text class="text-xs font-medium text-muted-foreground">
                  {t("usage.sidebar.emptyLabel")}
                </Text>
              </View>
            </Button>
          );
        }

        const layout = chosenLayout();
        const wrapped = layout === "wrapped";
        const lines: 1 | 2 = wrapped ? 2 : 1;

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
              accessibilityDescription={`layout:${layout};lines:${lines}`}
              class={
                wrapped
                  ? "w-full flex-row flex-wrap items-center gap-x-3 gap-y-1 overflow-hidden"
                  : "w-full flex-row items-center overflow-hidden"
              }
              style={
                wrapped
                  ? {
                      minHeight: 2 * SUMMARY_LINE_HEIGHT + SUMMARY_ROW_GAP,
                      maxHeight: 2 * SUMMARY_LINE_HEIGHT + SUMMARY_ROW_GAP,
                    }
                  : { minHeight: SUMMARY_LINE_HEIGHT }
              }
            >
              {state.sources.map((source, idx) =>
                renderSourceItems(source, layout, idx, wrapped),
              )}
            </View>
          </Button>
        );
      }}
    </View>
  );
}

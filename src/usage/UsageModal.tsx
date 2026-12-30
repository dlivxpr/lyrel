import { cleanup, effect, Scroll, signal, Text, View, windowSize, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type { UsageReportEntryDto } from "lyrel-native";
import { commandBus } from "../actions";
import { hostsMirror } from "../components/directory_state";
import {
  Badge,
  Button,
  currentDensity,
  Dialog,
  Empty,
  Icon,
  IconButton,
  Popover,
  ProviderIcon,
  Select,
  Switch,
  QuotaBarChart,
  QuotaGauge,
  Separator,
  Sheet,
  StatusPill,
  Surface,
  UsageDistributionChart,
  type QuotaBarItem,
  type UsageSeries,
} from "../ui";
import { createHostUsageClient, type UsageClient } from "./api";
import {
  extractReportMetrics,
  formatAmount,
  formatDeferredRetryLabel,
  formatDisplayPct,
  formatResetLabel,
  formatUsageSourceName,
  resolveUsedPct,
  resolveUsageStatusTone,
} from "./format";
import {
  projectUsageReports,
  resolveUsageHostId,
  usageSourceOptions,
  type UsageDisplayMode,
} from "./options";
import {
  closeUsageModal,
  isReportPinned,
  openUsageModal,
  pinnedReportIds,
  setUsageDisplayMode,
  setUsageSidebarVisible,
  syncHostUsage,
  togglePinnedReportId,
  usageDisplayMode,
  usageError,
  usageSidebarVisible,
  usageLoading,
  usageModalHostId,
  usageModalOpen,
  usageReports,
  usageSetting,
} from "./store";

export interface UsageModalProps {
  /** Optional controlled open state (defaults to global `usageModalOpen()`). */
  open?: boolean;
  /** Optional open change handler (defaults to `closeUsageModal()`). */
  onOpenChange?: (open: boolean) => void;
  /** Optional override for displayed reports (defaults to `usageReports()`). */
  reports?: readonly UsageReportEntryDto[];
  /** Optional override for loading flag. */
  loading?: boolean;
  /** Optional override for top-level error message. */
  error?: string | null;
  /** Optional override for host **Check usage** enabled flag. */
  enabled?: boolean;
  /** Optional injected client for refresh actions (defaults to active host). */
  client?: UsageClient;
  /** Optional explicit refresh callback (receives `{ forceRefresh: true }`). */
  onRefresh?: (input: { forceRefresh: true }) => Promise<void> | void;
  /** Optional presentation override (`"dialog"` desktop / `"sheet"` mobile). */
  forcePresentation?: "dialog" | "sheet";
  /** Optional fixed reference timestamp (ms) for deterministic countdown tests. */
  nowMs?: number;
  /** Optional reduced-motion override for previews and tests. */
  reducedMotion?: boolean;
  /** Optional stable test identifier. */
  testID?: string;
}

function buildQuotaBarItems(
  report: UsageReportEntryDto,
  nowMs: number,
  mode: UsageDisplayMode = "used",
): QuotaBarItem[] {
  const metrics = extractReportMetrics(report);
  return metrics.windows.map((w) => {
    const used = resolveUsedPct(w) ?? 0;
    const reset = formatResetLabel(w.resetsAt, nowMs);
    const tone =
      w.tone === "danger" || used >= 95
        ? "critical"
        : w.tone === "warning" || used >= 80
          ? "warning"
          : "series";
    return {
      id: `${report.id}:${w.id}`,
      label: w.shortLabel ?? w.label,
      used: Math.round(used),
      limit: 100,
      valueLabel: formatDisplayPct(w, mode) ?? `${Math.round(used)}%`,
      detail: reset ? t("usage.modal.resetsIn", { time: reset }) : undefined,
      tone,
    };
  });
}

function buildDistributionSeries(
  reports: readonly UsageReportEntryDto[],
): UsageSeries[] {
  const points: { label: string; value: number; valueLabel?: string }[] = [];
  for (const report of reports) {
    const metrics = extractReportMetrics(report);
    for (const w of metrics.windows) {
      const used = resolveUsedPct(w);
      if (used === null) continue;
      points.push({
        label: `${report.sourceLabel} ${w.shortLabel ?? w.label}`,
        value: Math.round(used),
        valueLabel: `${Math.round(used)}%`,
      });
    }
  }
  if (points.length === 0) return [];
  return [
    {
      id: "quota-utilization",
      label: t("usage.modal.chartHeading"),
      points,
      colorToken: "chart-1",
    },
  ];
}

function renderStatusBanner(
  report: UsageReportEntryDto,
  nowMs: number,
): JSX.Element | null {
  if (report.refreshDeferred) {
    const retry =
      formatDeferredRetryLabel(report.refreshDeferred.retryAt, nowMs) ??
      t("usage.time.now");
    return (
      <Surface
        testID={`usage-banner-deferred-${report.id}`}
        variant="muted"
        class="flex-row items-start gap-2 border border-warning/40 px-3 py-2"
      >
        <Icon name="alert-triangle" size="sm" tone="warning" />
        <View class="min-w-0 flex-1 gap-0.5">
          <Text class="text-xs font-semibold text-foreground">
            {t("usage.status.deferred")}
          </Text>
          <Text class="text-xs text-muted-foreground">
            {t("usage.status.deferredDetail", {
              reason: report.refreshDeferred.reason,
              time: retry,
            })}
          </Text>
        </View>
      </Surface>
    );
  }

  if (report.status === "error") {
    const retry = report.retryAt
      ? formatDeferredRetryLabel(report.retryAt, nowMs)
      : null;
    return (
      <Surface
        testID={`usage-banner-error-${report.id}`}
        variant="muted"
        class="flex-row items-start gap-2 border border-destructive/40 px-3 py-2"
      >
        <Icon name="alert-circle" size="sm" tone="destructive" />
        <View class="min-w-0 flex-1 gap-0.5">
          <Text class="text-xs font-semibold text-destructive">
            {t("usage.status.error")}
          </Text>
          <Text class="text-xs text-foreground">
            {report.error ?? t("usage.status.error")}
          </Text>
          {retry ? (
            <Text class="text-xs text-muted-foreground">
              {t("usage.status.errorRetry", { time: retry })}
            </Text>
          ) : null}
        </View>
      </Surface>
    );
  }

  if (report.status === "unavailable") {
    const problem = report.problem;
    let detail = t("usage.status.unavailable");
    if (problem?.kind === "expired") {
      detail = t("usage.status.unavailableExpired", {
        time: problem.expiresAt ?? "—",
      });
    } else if (problem?.kind === "rejected") {
      detail = t("usage.status.unavailableRejected", {
        status: problem.status ?? 401,
      });
    } else if (problem?.kind === "no_quota") {
      detail = problem.detail ?? t("usage.status.unavailableNoQuota");
    }
    return (
      <Surface
        testID={`usage-banner-unavailable-${report.id}`}
        variant="muted"
        class="flex-row items-start gap-2 border border-warning/40 px-3 py-2"
      >
        <Icon name="info" size="sm" tone="warning" />
        <View class="min-w-0 flex-1 gap-0.5">
          <Text class="text-xs font-semibold text-foreground">
            {t("usage.status.unavailable")}
          </Text>
          <Text class="text-xs text-muted-foreground">{detail}</Text>
          {problem?.refreshedBy ? (
            <Text class="text-xs text-muted-foreground">
              {t("usage.status.refreshedBy", { tool: problem.refreshedBy })}
            </Text>
          ) : null}
        </View>
      </Surface>
    );
  }

  if (report.status === "not_fetched") {
    return (
      <Surface
        testID={`usage-banner-not-fetched-${report.id}`}
        variant="muted"
        class="flex-row items-start gap-2 border border-border px-3 py-2"
      >
        <Icon name="info" size="sm" tone="muted-foreground" />
        <View class="min-w-0 flex-1 gap-0.5">
          <Text class="text-xs font-semibold text-foreground">
            {t("usage.status.notFetched")}
          </Text>
          <Text class="text-xs text-muted-foreground">
            {t("usage.status.notFetchedDetail")}
          </Text>
        </View>
      </Surface>
    );
  }

  return null;
}

/**
 * Route-less **Usage** modal displaying all **Usage reports** for the active Host.
 * - Desktop: centered `Dialog` (`src/ui`).
 * - Mobile (`ios`/`android` or narrow viewport): global bottom `Sheet` (`src/ui`).
 * - Renders quota charts strictly through `src/ui/` semantic plot wrappers
 *   (`QuotaBarChart`, `QuotaGauge`, `UsageDistributionChart`).
 * - Surfaces USD `< $1` up to 4 decimals, reset countdowns, honest status banners,
 *   device-local Pin toggles, and manual Refresh (`forceRefresh: true`).
 */
export function UsageModal(props: UsageModalProps): JSX.Element {
  const localRefreshing = signal(false);
  const optionsOpen = signal(false);
  const selectedHostId = signal<string | null>(usageModalHostId());
  const selectedSourceIds = signal<readonly string[] | null>(null);
  const localDisplayMode = signal<UsageDisplayMode>(usageDisplayMode());
  let popOverlay: (() => void) | null = null;

  const isOpen = () => props.open ?? usageModalOpen();
  const isEnabled = () => props.enabled ?? usageSetting().enabled;
  const list = () => props.reports ?? usageReports();
  const projectedList = () => projectUsageReports(list(), { visibleSourceIds: selectedSourceIds() });
  const sourceOptions = () => usageSourceOptions(list(), selectedSourceIds());
  const isLoading = () => (props.loading ?? usageLoading()) || localRefreshing();
  const topError = () => props.error ?? usageError();
  const nowMs = () => props.nowMs ?? Date.now();

  const useSheet = () => {
    if (props.forcePresentation === "sheet") return true;
    if (props.forcePresentation === "dialog") return false;
    return currentDensity().family === "mobile";
  };

  const setOpen = (next: boolean) => {
    if (props.onOpenChange) {
      props.onOpenChange(next);
    } else if (!next) {
      closeUsageModal();
    }
  };

  const detachOverlay = () => {
    popOverlay?.();
    popOverlay = null;
  };

  effect(() => {
    const open = isOpen();
    queueMicrotask(() => {
      if (open && isOpen() && !popOverlay) {
        popOverlay = commandBus.pushOverlay({
          id: "usage-modal-overlay",
          dismiss: () => setOpen(false),
        });
      } else if (!open && popOverlay) {
        detachOverlay();
      }
    });
  });

  cleanup(() => detachOverlay());

  const toggleSource = (sourceId: string) => {
    const all = sourceOptions().map((source) => source.id);
    const current = selectedSourceIds() ?? all;
    const next = current.includes(sourceId)
      ? current.filter((id) => id !== sourceId)
      : [...current, sourceId];
    selectedSourceIds.set(next);
  };

  const handleHostChange = async (hostId: string) => {
    selectedHostId.set(hostId);
    openUsageModal(hostId);
    const { client, dispose } = createHostUsageClient(hostId);
    try {
      await syncHostUsage(client, { hostId });
    } finally {
      dispose();
    }
  };

  const handleRefresh = async () => {
    if (localRefreshing()) return;
    localRefreshing.set(true);
    try {
      if (props.onRefresh) {
        await props.onRefresh({ forceRefresh: true });
      } else if (props.client) {
        await syncHostUsage(props.client, { forceRefresh: true });
      } else {
        const hostId =
          usageModalHostId() ??
          hostsMirror().find((h) => h.state === "connected")?.hostId ??
          null;
        if (hostId) {
          const { client, dispose } = createHostUsageClient(hostId);
          try {
            await syncHostUsage(client, { forceRefresh: true, hostId });
          } finally {
            dispose();
          }
        }
      }
    } finally {
      localRefreshing.set(false);
    }
  };

  const renderHeader = (): JSX.Element => (
    <View class="flex-row items-center justify-between gap-3 border-b border-border px-4 py-3">
      <View class="min-w-0 flex-1 gap-0.5">
        <Text role="header" class="text-base font-semibold text-popover-foreground">
          {t("usage.modal.title")}
        </Text>
        <Text class="text-xs text-muted-foreground">
          {t("usage.modal.subtitle")}
        </Text>
      </View>
      <View class="flex-row items-center gap-1.5">
        <Button
          testID="usage-modal-refresh-btn"
          variant="outline"
          size="sm"
          loading={isLoading()}
          disabled={isLoading() || !isEnabled()}
          onPress={() => void handleRefresh()}
        >
          {isLoading() ? t("usage.modal.refreshing") : t("usage.modal.refresh")}
        </Button>
        <Popover
          testID="usage-modal-options"
          placement="bottom"
          align="end"
          open={optionsOpen()}
          onOpenChange={({ open }) => optionsOpen.set(open)}
          trigger={
            <IconButton
              testID="usage-modal-options-btn"
              icon="settings"
              size="sm"
              variant="ghost"
              accessibilityLabel={t("usage.modal.options")}
              hasPopup
              expanded={optionsOpen()}
              onPress={() => optionsOpen.set(!optionsOpen())}
            />
          }
        >
          <View class="w-64 gap-3">
            <Text class="text-sm font-semibold text-foreground">{t("usage.modal.options")}</Text>
            {hostsMirror().length > 0 ? (
              <Select
                size="sm"
                value={resolveUsageHostId(selectedHostId(), hostsMirror())}
                accessibilityLabel={t("usage.modal.hostOption")}
                items={hostsMirror().map((host) => ({ value: host.hostId, title: host.label }))}
                onChange={({ value }) => {
                  if (value) void handleHostChange(value);
                }}
              />
            ) : null}
            <View class="gap-1">
              <Text class="text-xs font-medium text-muted-foreground">{t("usage.modal.sourcesOption")}</Text>
              {sourceOptions().map((source) => (
                <Button
                  testID={`usage-source-option-${source.id}`}
                  variant={source.visible ? "secondary" : "ghost"}
                  size="sm"
                  class="justify-start"
                  selected={source.visible}
                  onPress={() => toggleSource(source.id)}
                >
                  {source.visible ? <Icon name="check" size="sm" tone="foreground" /> : null}{source.label}
                </Button>
              ))}
            </View>
            <View class="gap-1">
              <Text class="text-xs font-medium text-muted-foreground">{t("usage.modal.displayOption")}</Text>
              <View class="flex-row gap-1">
                {(["used", "remaining"] as UsageDisplayMode[]).map((mode) => (
                  <Button
                    variant={localDisplayMode() === mode ? "secondary" : "ghost"}
                    size="sm"
                    selected={localDisplayMode() === mode}
                    onPress={() => {
                      localDisplayMode.set(mode);
                      setUsageDisplayMode(mode);
                    }}
                  >
                    {t(`usage.modal.${mode}Option` as Parameters<typeof t>[0])}
                  </Button>
                ))}
              </View>
            </View>
            <Switch
              checked={usageSidebarVisible()}
              accessibilityLabel={t("usage.modal.sidebarOption")}
              onChange={({ checked }) => setUsageSidebarVisible(checked)}
            />
          </View>
        </Popover>
        <Button
          testID="usage-modal-close-btn"
          variant="ghost"
          size="sm"
          accessibilityLabel={t("usage.modal.close")}
          onPress={() => setOpen(false)}
        >
          {t("usage.modal.close")}
        </Button>
      </View>
    </View>
  );

  const renderBody = (isSheet: boolean): JSX.Element => (
    <Scroll
      class={isSheet ? "flex-1" : undefined}
      fadingEdgeLength={12}
      style={
        isSheet
          ? undefined
          : {
            maxHeight: Math.max(
              320,
              Math.min(620, Math.round(windowSize().height * 0.72)),
            ),
          }
      }
      contentClass="gap-4 p-4"
    >
      {() => {
        if (!isEnabled()) {
          return (
            <Empty
              testID="usage-modal-disabled"
              icon="info"
              title={t("usage.modal.disabledTitle")}
              description={t("usage.modal.disabledDesc")}
            />
          );
        }

        const err = topError();
        const reports = projectedList();

        return (
          <View class="gap-4">
            {err ? (
              <Surface
                testID="usage-modal-error-banner"
                variant="muted"
                class="flex-row items-center gap-2 border border-destructive/40 px-3 py-2"
              >
                <Icon name="alert-circle" size="sm" tone="destructive" />
                <Text role="alert" class="flex-1 text-xs text-destructive">
                  {err}
                </Text>
              </Surface>
            ) : null}

            {reports.length === 0 ? (
              <Empty
                testID="usage-modal-empty"
                icon="sparkles"
                title={t("usage.modal.emptyTitle")}
                description={t("usage.modal.emptyDesc")}
                action={
                  <Button
                    variant="outline"
                    size="sm"
                    onPress={() => void handleRefresh()}
                  >
                    {t("usage.modal.refresh")}
                  </Button>
                }
              />
            ) : (
              <View class="gap-4">
                {() => {
                  const series = buildDistributionSeries(reports);
                  if (series.length === 0) return null;
                  return (
                    <Surface variant="card" class="gap-2 p-3">
                      <Text role="header" class="text-xs font-semibold text-foreground">
                        {t("usage.modal.chartHeading")}
                      </Text>
                      <UsageDistributionChart
                        testID="usage-modal-distribution-chart"
                        series={series}
                        variant="bar"
                        height={148}
                        formatValue={(val) => `${Math.round(val)}%`}
                        showLegend={false}
                        reducedMotion={props.reducedMotion}
                      />
                    </Surface>
                  );
                }}

                {reports.map((report) => {
                  const metrics = extractReportMetrics(report);
                  const sourceName = formatUsageSourceName(report);
                  const pinned = () => {
                    // Read reactive signal so pin buttons stay synced immediately.
                    void pinnedReportIds();
                    return isReportPinned(report.id);
                  };
                  const barItems = buildQuotaBarItems(report, nowMs(), localDisplayMode());
                  const primaryWindow =
                    metrics.windows.find((w) => w.summary) ??
                    metrics.windows[0] ??
                    null;
                  const primaryPct = primaryWindow
                    ? resolveUsedPct(primaryWindow)
                    : null;

                  return (
                    <Surface
                      testID={`usage-report-card-${report.id}`}
                      variant="card"
                      class="gap-3 p-3.5"
                    >
                      <View class="flex-row flex-wrap items-center justify-between gap-2">
                        <View class="min-w-0 flex-1 flex-row items-center gap-2">
                          <ProviderIcon
                            provider={report.icon ?? report.sourceId}
                            size="md"
                            accessibilityLabel={sourceName}
                          />
                          <View class="min-w-0 flex-1">
                            <View class="flex-row flex-wrap items-center gap-1.5">
                              <Text class="text-sm font-semibold text-foreground">
                                {sourceName}
                              </Text>
                              {report.accountLabel ? (
                                <Text class="text-xs text-muted-foreground">
                                  {report.accountLabel}
                                </Text>
                              ) : null}
                              {metrics.planLabel ? (
                                <Badge variant="outline" size="sm">
                                  {metrics.planLabel}
                                </Badge>
                              ) : null}
                              {report.refresh === "manual" ? (
                                <Badge variant="secondary" size="sm">
                                  {t("usage.modal.manualRefreshBadge")}
                                </Badge>
                              ) : null}
                            </View>
                            {metrics.usingLastSuccessful ? (
                              <Text class="text-xs text-muted-foreground">
                                {t("usage.modal.lastKnownSnapshot")}
                              </Text>
                            ) : null}
                          </View>
                        </View>

                        <View class="flex-row items-center gap-1.5">
                          <StatusPill
                            size="sm"
                            dot
                            tone={
                              report.refreshDeferred
                                ? "warning"
                                : report.status === "error"
                                  ? "destructive"
                                  : report.status === "unavailable"
                                    ? "warning"
                                    : report.status === "not_fetched"
                                      ? "muted"
                                      : "success"
                            }
                          >
                            {report.refreshDeferred
                              ? t("usage.status.deferred")
                              : report.status === "error"
                                ? t("usage.status.error")
                                : report.status === "unavailable"
                                  ? t("usage.status.unavailable")
                                  : report.status === "not_fetched"
                                    ? t("usage.status.notFetched")
                                    : t("usage.status.available")}
                          </StatusPill>

                          <Button
                            testID={`usage-pin-btn-${report.id}`}
                            variant={pinned() ? "secondary" : "outline"}
                            size="sm"
                            selected={pinned()}
                            accessibilityLabel={
                              pinned()
                                ? t("usage.modal.unpinAriaLabel", { name: sourceName })
                                : t("usage.modal.pinAriaLabel", { name: sourceName })
                            }
                            onPress={() => togglePinnedReportId(report.id)}
                          >
                            {pinned()
                              ? t("usage.modal.pinnedAction")
                              : t("usage.modal.pinAction")}
                          </Button>
                        </View>
                      </View>

                      {renderStatusBanner(report, nowMs())}

                      {barItems.length > 0 ? (
                        <View class="flex-row flex-wrap items-center gap-3">
                          {primaryWindow && primaryPct !== null ? (
                            <QuotaGauge
                              testID={`usage-gauge-${report.id}`}
                              value={primaryPct}
                              max={100}
                              size="sm"
                              label={primaryWindow.shortLabel ?? primaryWindow.label}
                              subtitle={
                                formatResetLabel(primaryWindow.resetsAt, nowMs())
                                  ? t("usage.modal.resetsIn", {
                                    time:
                                      formatResetLabel(
                                        primaryWindow.resetsAt,
                                        nowMs(),
                                      ) ?? "",
                                  })
                                  : undefined
                              }
                              reducedMotion={props.reducedMotion}
                            />
                          ) : null}
                          <View class="min-w-48 flex-1">
                            <QuotaBarChart
                              testID={`usage-bar-chart-${report.id}`}
                              items={barItems}
                              orientation="horizontal"
                              height={Math.max(108, barItems.length * 44)}
                              reducedMotion={props.reducedMotion}
                            />
                          </View>
                        </View>
                      ) : null}

                      {metrics.windows.length > 0 ? (
                        <View class="gap-1.5">
                          {metrics.windows.map((w) => {
                            const usedPct = resolveUsedPct(w);
                            const reset = formatResetLabel(w.resetsAt, nowMs());
                            return (
                              <View class="flex-row flex-wrap items-center justify-between gap-2">
                                <Text class="text-xs font-medium text-foreground">
                                  {w.label}
                                </Text>
                                <View class="flex-row items-center gap-2">
                                  {reset ? (
                                    <Text class="text-xs text-muted-foreground tabular-nums">
                                      {t("usage.modal.resetsIn", { time: reset })}
                                    </Text>
                                  ) : null}
                                  {usedPct !== null ? (
                                    <Badge
                                      variant={
                                        resolveUsageStatusTone(w.tone, usedPct) ===
                                          "destructive"
                                          ? "destructive"
                                          : resolveUsageStatusTone(
                                            w.tone,
                                            usedPct,
                                          ) === "warning"
                                            ? "warning"
                                            : "outline"
                                      }
                                      size="sm"
                                    >
                                      {formatDisplayPct(w, localDisplayMode()) ?? `${Math.round(usedPct)}%`}
                                    </Badge>
                                  ) : null}
                                </View>
                              </View>
                            );
                          })}
                        </View>
                      ) : null}

                      {metrics.balances.length > 0 ? (
                        <View class="gap-1.5">
                          <Separator />
                          <Text class="text-xs font-semibold text-muted-foreground">
                            {t("usage.modal.balancesHeading")}
                          </Text>
                          {metrics.balances.map((b) => (
                            <View class="flex-row flex-wrap items-center justify-between gap-2">
                              <Text class="text-xs font-medium text-foreground">
                                {b.label}
                              </Text>
                              <View class="flex-row flex-wrap items-center gap-3">
                                {b.used !== null && b.used !== undefined ? (
                                  <Text class="text-xs text-foreground tabular-nums">
                                    {`${t("usage.modal.usedLabel")}: ${formatAmount(b.used, b.unit)}`}
                                  </Text>
                                ) : null}
                                {b.remaining !== null && b.remaining !== undefined ? (
                                  <Text class="text-xs text-foreground tabular-nums">
                                    {`${t("usage.modal.remainingLabel")}: ${formatAmount(b.remaining, b.unit)}`}
                                  </Text>
                                ) : null}
                                {b.limit !== null && b.limit !== undefined ? (
                                  <Text class="text-xs text-muted-foreground tabular-nums">
                                    {`${t("usage.modal.limitLabel")}: ${formatAmount(b.limit, b.unit)}`}
                                  </Text>
                                ) : null}
                              </View>
                            </View>
                          ))}
                        </View>
                      ) : null}

                      {metrics.details.length > 0 ? (
                        <View class="gap-1">
                          <Separator />
                          <Text class="text-xs font-semibold text-muted-foreground">
                            {t("usage.modal.detailsHeading")}
                          </Text>
                          {metrics.details.map((d) => (
                            <View class="flex-row items-center justify-between gap-2">
                              <Text class="text-xs text-muted-foreground">
                                {d.label}
                              </Text>
                              <Text class="text-xs text-foreground tabular-nums">
                                {d.value}
                              </Text>
                            </View>
                          ))}
                        </View>
                      ) : null}

                      {report.loginErrors.length > 0 ? (
                        <View class="gap-1">
                          <Separator />
                          <Text class="text-xs font-semibold text-warning">
                            {t("usage.status.loginErrorsHeading")}
                          </Text>
                          {report.loginErrors.map((le) => (
                            <Text class="text-xs text-muted-foreground">
                              {`${le.harness}: ${le.error ?? le.problem?.detail ?? le.problem?.kind ?? le.status}`}
                            </Text>
                          ))}
                        </View>
                      ) : null}
                    </Surface>
                  );
                })}
              </View>
            )}
          </View>
        );
      }}
    </Scroll>
  );

  return (
    <View>
      {() =>
        useSheet() ? (
          <Sheet
            testID={props.testID ?? "usage-modal-sheet"}
            open={isOpen()}
            side="bottom"
            detents={["medium", "large"]}
            accessibilityLabel={t("usage.modal.title")}
            onOpenChange={({ open }) => setOpen(open)}
          >
            <View testID="usage-modal-sheet-body" class="flex-1">
              {renderHeader()}
              {renderBody(true)}
            </View>
          </Sheet>
        ) : (
          <Dialog
            testID={props.testID ?? "usage-modal-dialog"}
            open={isOpen()}
            class="max-w-2xl"
            style={{
              maxWidth: Math.min(720, Math.max(480, windowSize().width - 64)),
            }}
            accessibilityLabel={t("usage.modal.title")}
            reducedMotion={props.reducedMotion}
            onOpenChange={({ open }) => setOpen(open)}
          >
            <View testID="usage-modal-dialog-body" class="flex-col">
              {renderHeader()}
              {renderBody(false)}
            </View>
          </Dialog>
        )
      }
    </View>
  );
}

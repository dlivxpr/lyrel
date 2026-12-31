import { Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type { UsageReportEntryDto } from "lyrel-native";
import {
  Badge,
  Button,
  Icon,
  IconButton,
  ProviderIcon,
  QuotaBarChart,
  QuotaGauge,
  Separator,
  StatusPill,
  Surface,
  type QuotaBarItem,
} from "../ui";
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
import type { UsageDisplayMode } from "./options";
import { canPinBalance } from "./pinned";
import { isUsagePinActive, toggleUsagePin, usagePins } from "./store";

export interface UsageReportCardProps {
  readonly report: UsageReportEntryDto;
  readonly displayMode: UsageDisplayMode;
  readonly nowMs: number;
  readonly refreshing?: boolean;
  readonly disabled?: boolean;
  readonly pinnable?: boolean;
  readonly showCharts?: boolean;
  readonly testIDPrefix?: string;
  readonly reducedMotion?: boolean;
  readonly onRefreshReport?: (reportId: string) => void;
}

function buildQuotaBarItems(
  report: UsageReportEntryDto,
  nowMs: number,
  mode: UsageDisplayMode,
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
 * Shared Paseo-aligned Usage report card used in both Settings → Usage and the Usage modal.
 * Includes per-card Refresh (critical for manual-only sources like Antigravity) and optional Pin.
 */
export function UsageReportCard(props: UsageReportCardProps): JSX.Element {
  const prefix = () => props.testIDPrefix ?? "";
  const showCharts = () => props.showCharts !== false;
  const report = () => props.report;
  const metrics = () => extractReportMetrics(report());
  const sourceName = () => formatUsageSourceName(report());
  const barItems = () =>
    showCharts() ? buildQuotaBarItems(report(), props.nowMs, props.displayMode) : [];
  const primaryWindow = () =>
    metrics().windows.find((w) => w.summary) ?? metrics().windows[0] ?? null;
  const primaryPct = () => {
    const win = primaryWindow();
    return win ? resolveUsedPct(win) : null;
  };
  const isPinned = (pin: { sourceId: string; windowId: string } | { sourceId: string; balanceId: string }) => {
    void usagePins();
    return isUsagePinActive(pin);
  };

  return (
    <Surface
      testID={`${prefix()}usage-report-card-${props.report.id}`}
      variant="card"
      class="gap-3 p-3.5"
    >
      <View class="flex-row flex-wrap items-center justify-between gap-2">
        <View class="min-w-0 flex-1 flex-row items-center gap-2">
          <ProviderIcon
            provider={props.report.icon ?? props.report.sourceId}
            size="md"
            accessibilityLabel={sourceName()}
          />
          <View class="min-w-0 flex-1">
            <View class="flex-row flex-wrap items-center gap-1.5">
              <Text class="text-sm font-semibold text-foreground">
                {sourceName()}
              </Text>
              {props.report.accountLabel &&
              props.report.accountLabel.trim().toLowerCase() !==
                sourceName().trim().toLowerCase() ? (
                <Text class="text-xs text-muted-foreground">
                  {props.report.accountLabel}
                </Text>
              ) : null}
              {() =>
                metrics().planLabel ? (
                  <Badge variant="outline" size="sm">
                    {metrics().planLabel}
                  </Badge>
                ) : null
              }
              {props.report.refresh === "manual" ? (
                <Badge variant="secondary" size="sm">
                  {t("usage.modal.manualRefreshBadge")}
                </Badge>
              ) : null}
            </View>
            {() =>
              metrics().usingLastSuccessful ? (
                <Text class="text-xs text-muted-foreground">
                  {t("usage.modal.lastKnownSnapshot")}
                </Text>
              ) : null
            }
          </View>
        </View>

        <View class="flex-row items-center gap-1.5">
          <StatusPill
            size="sm"
            dot
            tone={
              props.report.refreshDeferred
                ? "warning"
                : props.report.status === "error"
                  ? "destructive"
                  : props.report.status === "unavailable"
                    ? "warning"
                    : props.report.status === "not_fetched"
                      ? "muted"
                      : "success"
            }
          >
            {props.report.refreshDeferred
              ? t("usage.status.deferred")
              : props.report.status === "error"
                ? t("usage.status.error")
                : props.report.status === "unavailable"
                  ? t("usage.status.unavailable")
                  : props.report.status === "not_fetched"
                    ? t("usage.status.notFetched")
                    : t("usage.status.available")}
          </StatusPill>

          {props.onRefreshReport ? (
            <IconButton
              testID={`${prefix()}usage-card-refresh-${props.report.id}`}
              icon="rotate-cw"
              size="sm"
              variant="ghost"
              loading={Boolean(props.refreshing)}
              disabled={Boolean(props.refreshing) || Boolean(props.disabled)}
              accessibilityLabel={`${t("usage.modal.refresh")} ${sourceName()}`}
              onPress={() => props.onRefreshReport?.(props.report.id)}
            />
          ) : null}
        </View>
      </View>

      {() => renderStatusBanner(report(), props.nowMs)}

      {() => {
        if (!showCharts()) return null;
        const items = barItems();
        if (items.length === 0) return null;
        const win = primaryWindow();
        const pct = primaryPct();
        return (
          <View class="flex-row items-center gap-4">
            {win && pct !== null ? (
              <View class="shrink-0">
                <QuotaGauge
                  testID={`usage-gauge-${props.report.id}`}
                  value={pct}
                  max={100}
                  size="sm"
                  label={win.shortLabel ?? win.label}
                  subtitle={
                    formatResetLabel(win.resetsAt, props.nowMs)
                      ? t("usage.modal.resetsIn", {
                          time: formatResetLabel(win.resetsAt, props.nowMs) ?? "",
                        })
                      : undefined
                  }
                  reducedMotion={props.reducedMotion}
                />
              </View>
            ) : null}
            <View class="min-w-0 flex-1 overflow-hidden">
              <QuotaBarChart
                testID={`usage-bar-chart-${props.report.id}`}
                items={items}
                orientation="horizontal"
                height={Math.max(108, items.length * 44)}
                reducedMotion={props.reducedMotion}
              />
            </View>
          </View>
        );
      }}

      {() => {
        const wins = metrics().windows;
        if (wins.length === 0) return null;
        const canPin = props.pinnable !== false;
        return (
          <View class="gap-1.5">
            {wins.map((w) => {
              const usedPct = resolveUsedPct(w);
              const reset = formatResetLabel(w.resetsAt, props.nowMs);
              const tone = resolveUsageStatusTone(w.tone, usedPct);
              const barColor =
                tone === "destructive"
                  ? "bg-destructive"
                  : tone === "warning"
                    ? "bg-warning"
                    : "bg-success";
              const pin = { sourceId: props.report.sourceId, windowId: w.id };
              const rowContent = (
                <View class="w-full gap-1">
                  <View class="flex-row flex-wrap items-center justify-between gap-2">
                    <Text class="min-w-0 flex-1 text-xs font-medium text-foreground">
                      {w.label}
                    </Text>
                    <View class="shrink-0 flex-row items-center gap-2">
                      {reset ? (
                        <Text class="text-xs text-muted-foreground tabular-nums">
                          {t("usage.modal.resetsIn", { time: reset })}
                        </Text>
                      ) : null}
                      {usedPct !== null ? (
                        <Badge
                          variant={
                            tone === "destructive"
                              ? "destructive"
                              : tone === "warning"
                                ? "warning"
                                : "outline"
                          }
                          size="sm"
                        >
                          {formatDisplayPct(w, props.displayMode) ??
                            `${Math.round(usedPct)}%`}
                        </Badge>
                      ) : null}
                      {canPin && usedPct !== null ? (
                        <View
                          testID={
                            isPinned(pin)
                              ? "usage-pin-glyph-pinned"
                              : "usage-pin-glyph-unpinned"
                          }
                          class="size-3.5 items-center justify-center"
                        >
                          <Icon
                            name="pin"
                            size="xs"
                            tone={isPinned(pin) ? "foreground" : "muted-foreground"}
                          />
                        </View>
                      ) : null}
                    </View>
                  </View>
                  {!showCharts() && usedPct !== null ? (
                    <View class="h-1.5 w-full overflow-hidden rounded-full bg-muted">
                      <View
                        class={`h-full rounded-full ${barColor}`}
                        style={{
                          width: `${Math.max(0, Math.min(100, usedPct))}%`,
                        }}
                      />
                    </View>
                  ) : null}
                </View>
              );

              if (!canPin || usedPct === null) {
                return rowContent;
              }

              const pinned = isPinned(pin);
              return (
                <Button
                  testID={`${prefix()}usage-pin-${props.report.sourceId}-${w.id}`}
                  variant="ghost"
                  size="sm"
                  role="checkbox"
                  accessibilityState={{ checked: pinned }}
                  accessibilityLabel={
                    pinned
                      ? t("usage.modal.unpinAriaLabel", { name: `${sourceName()} ${w.label}` })
                      : t("usage.modal.pinAriaLabel", { name: `${sourceName()} ${w.label}` })
                  }
                  class="h-auto w-full justify-start rounded-md px-1.5 py-1 hover:bg-surface-hover"
                  onPress={() => toggleUsagePin(pin)}
                >
                  {rowContent}
                </Button>
              );
            })}
          </View>
        );
      }}

      {() => {
        const bals = metrics().balances;
        if (bals.length === 0) return null;
        const canPin = props.pinnable !== false;
        return (
          <View class="gap-1.5">
            <Separator />
            <Text class="text-xs font-semibold text-muted-foreground">
              {t("usage.modal.balancesHeading")}
            </Text>
            {bals.map((b) => {
              const pinnableBalance = canPin && canPinBalance(b);
              const pin = { sourceId: props.report.sourceId, balanceId: b.id };
              const pinned = pinnableBalance ? isPinned(pin) : false;
              const rowContent = (
                <View class="w-full flex-row flex-wrap items-center justify-between gap-2">
                  <Text class="text-xs font-medium text-foreground">{b.label}</Text>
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
                    {pinnableBalance ? (
                      <View
                        testID={
                          pinned
                            ? "usage-pin-glyph-pinned"
                            : "usage-pin-glyph-unpinned"
                        }
                        class="size-3.5 items-center justify-center"
                      >
                        <Icon
                          name="pin"
                          size="xs"
                          tone={pinned ? "foreground" : "muted-foreground"}
                        />
                      </View>
                    ) : null}
                  </View>
                </View>
              );

              if (!pinnableBalance) {
                return rowContent;
              }

              return (
                <Button
                  testID={`${prefix()}usage-pin-${props.report.sourceId}-balance-${b.id}`}
                  variant="ghost"
                  size="sm"
                  role="checkbox"
                  accessibilityState={{ checked: pinned }}
                  accessibilityLabel={
                    pinned
                      ? t("usage.modal.unpinAriaLabel", { name: `${sourceName()} ${b.label}` })
                      : t("usage.modal.pinAriaLabel", { name: `${sourceName()} ${b.label}` })
                  }
                  class="h-auto w-full justify-start rounded-md px-1.5 py-1 hover:bg-surface-hover"
                  onPress={() => toggleUsagePin(pin)}
                >
                  {rowContent}
                </Button>
              );
            })}
          </View>
        );
      }}

      {() => {
        const details = metrics().details;
        if (details.length === 0) return null;
        return (
          <View class="gap-1">
            <Separator />
            <Text class="text-xs font-semibold text-muted-foreground">
              {t("usage.modal.detailsHeading")}
            </Text>
            {details.map((d) => (
              <View class="flex-row items-center justify-between gap-2">
                <Text class="text-xs text-muted-foreground">{d.label}</Text>
                <Text class="text-xs text-foreground tabular-nums">{d.value}</Text>
              </View>
            ))}
          </View>
        );
      }}

      {props.report.loginErrors.length > 0 ? (
        <View class="gap-1">
          <Separator />
          <Text class="text-xs font-semibold text-warning">
            {t("usage.status.loginErrorsHeading")}
          </Text>
          {props.report.loginErrors.map((le) => (
            <Text class="text-xs text-muted-foreground">
              {`${le.harness}: ${le.error ?? le.problem?.detail ?? le.problem?.kind ?? le.status}`}
            </Text>
          ))}
        </View>
      ) : null}
    </Surface>
  );
}

import { Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type { UsageReportEntryDto } from "lyrel-native";
import { Badge, ProviderIcon, Separator, StatusPill, Surface } from "../ui";
import {
  extractReportMetrics,
  formatAmount,
  formatDeferredRetryLabel,
  formatResetLabel,
  formatUsageSourceName,
  resolveUsedPct,
  resolveUsageStatusTone,
} from "./format";
import { usageReports, usageSetting } from "./store";

export interface AgentSessionUsageCardProps {
  /** Optional explicit report(s) for this agent session's linked account. */
  reports?: readonly UsageReportEntryDto[];
  /** Optional provider/source ID hint to filter global `usageReports()` mirror. */
  providerId?: string | null;
  /** Optional host **Check usage** enabled override. */
  enabled?: boolean;
  /** Optional fixed reference timestamp (ms) for deterministic countdown tests. */
  nowMs?: number;
  /** Optional stable test identifier. */
  testID?: string;
}

/**
 * Compact single-agent **Usage report** card mounted inside the **Agent session**
 * context-window / turn usage area.
 *
 * Design rules:
 * - **NO Pin button** (pinning lives solely in the full Usage modal).
 * - Automatically returns `null` when the Host disables/does not support usage
 *   or when no linked account report exists.
 * - Contains ZERO persistent `signal()` allocations so it is 100% safe inside
 *   recycled `List` rows (`TurnFooterBar`).
 */
export function AgentSessionUsageCard(
  props: AgentSessionUsageCardProps,
): JSX.Element | null {
  const resolveMatchedReports = (): readonly UsageReportEntryDto[] => {
    const enabled = props.enabled ?? usageSetting().enabled;
    if (!enabled) return [];
    if (props.reports !== undefined) {
      return props.reports;
    }
    const hint = props.providerId?.trim().toLowerCase();
    if (!hint) return [];
    return usageReports().filter((r) => {
      if (r.sourceId.toLowerCase() === hint) return true;
      return r.providerInstances.some(
        (inst) =>
          inst.id.toLowerCase() === hint || inst.label.toLowerCase() === hint,
      );
    });
  };

  return (
    <View>
      {() => {
        const matched = resolveMatchedReports();
        if (matched.length === 0) {
          return null;
        }
        const now = props.nowMs ?? Date.now();
        return (
          <View
            testID={props.testID ?? "agent-session-usage-card"}
            class="gap-2 pt-1.5"
          >
            <Separator />
            <Text role="header" class="text-xs font-semibold text-muted-foreground">
              {t("usage.agentCard.heading")}
            </Text>
            {matched.map((report) => {
              const metrics = extractReportMetrics(report);
              const sourceName = formatUsageSourceName(report);
              const retry = report.refreshDeferred
                ? formatDeferredRetryLabel(report.refreshDeferred.retryAt, now)
                : null;
              return (
                <Surface
                  testID={`agent-session-usage-report-${report.id}`}
                  variant="muted"
                  class="gap-1.5 border border-border/70 px-2.5 py-2"
                >
                  <View class="flex-row items-center justify-between gap-2">
                    <View class="min-w-0 flex-1 flex-row items-center gap-1.5">
                      <ProviderIcon
                        provider={report.icon ?? report.sourceId}
                        size="sm"
                        tone="muted-foreground"
                        accessibilityLabel={sourceName}
                      />
                      <Text class="truncate text-xs font-medium text-foreground">
                        {sourceName}
                      </Text>
                      {metrics.planLabel ? (
                        <Badge variant="outline" size="sm">
                          {metrics.planLabel}
                        </Badge>
                      ) : null}
                    </View>
                    {report.refreshDeferred ? (
                      <StatusPill size="sm" dot tone="warning">
                        {retry ?? t("usage.status.deferred")}
                      </StatusPill>
                    ) : report.status === "error" ? (
                      <StatusPill size="sm" dot tone="destructive">
                        {t("usage.status.error")}
                      </StatusPill>
                    ) : null}
                  </View>

                  {metrics.windows.slice(0, 2).map((w) => {
                    const usedPct = resolveUsedPct(w);
                    const reset = formatResetLabel(w.resetsAt, now);
                    const tone = resolveUsageStatusTone(w.tone, usedPct);
                    return (
                      <View class="flex-row items-center justify-between gap-2">
                        <Text class="text-xs text-muted-foreground">
                          {w.shortLabel ?? w.label}
                        </Text>
                        <View class="flex-row items-center gap-2">
                          {reset ? (
                            <Text class="text-xs text-muted-foreground tabular-nums">
                              {reset}
                            </Text>
                          ) : null}
                          {usedPct !== null ? (
                            <Text
                              class={`text-xs font-medium tabular-nums ${
                                tone === "destructive"
                                  ? "text-destructive"
                                  : tone === "warning"
                                    ? "text-warning"
                                    : "text-foreground"
                              }`}
                            >
                              {`${Math.round(usedPct)}%`}
                            </Text>
                          ) : null}
                        </View>
                      </View>
                    );
                  })}

                  {metrics.balances.slice(0, 1).map((b) => {
                    const val =
                      b.remaining !== null && b.remaining !== undefined
                        ? b.remaining
                        : b.used;
                    if (val === null || val === undefined) return null;
                    return (
                      <View class="flex-row items-center justify-between gap-2">
                        <Text class="text-xs text-muted-foreground">
                          {b.shortLabel ?? b.label}
                        </Text>
                        <Text class="text-xs font-medium text-foreground tabular-nums">
                          {formatAmount(val, b.unit)}
                        </Text>
                      </View>
                    );
                  })}
                </Surface>
              );
            })}
          </View>
        );
      }}
    </View>
  );
}

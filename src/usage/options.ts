import type { UsageReportEntryDto } from "lyrel-native";

export type UsageDisplayMode = "used" | "remaining";

export interface UsageProjectionOptions {
  readonly hostId?: string | null;
  readonly visibleSourceIds?: readonly string[] | null;
  readonly displayMode?: UsageDisplayMode;
  readonly showSidebar?: boolean;
}

export interface UsageSourceOption {
  readonly id: string;
  readonly label: string;
  readonly visible: boolean;
}

export function resolveUsageHostId(
  requested: string | null | undefined,
  hosts: readonly { hostId: string; state?: string }[],
): string | null {
  if (requested && hosts.some((host) => host.hostId === requested)) return requested;
  return hosts.find((host) => host.state === "connected")?.hostId ?? hosts[0]?.hostId ?? null;
}

export function usageSourceOptions(
  reports: readonly UsageReportEntryDto[],
  visibleSourceIds?: readonly string[] | null,
): UsageSourceOption[] {
  const visible = visibleSourceIds === null || visibleSourceIds === undefined
    ? null
    : new Set(visibleSourceIds);
  const seen = new Set<string>();
  const options: UsageSourceOption[] = [];
  for (const report of reports) {
    if (seen.has(report.sourceId)) continue;
    seen.add(report.sourceId);
    options.push({
      id: report.sourceId,
      label: report.sourceLabel,
      visible: visible === null || visible.has(report.sourceId),
    });
  }
  return options.sort((a, b) => a.label.localeCompare(b.label) || a.id.localeCompare(b.id));
}

export function projectUsageReports(
  reports: readonly UsageReportEntryDto[],
  options: UsageProjectionOptions = {},
): UsageReportEntryDto[] {
  const visible = options.visibleSourceIds == null ? null : new Set(options.visibleSourceIds);
  return reports.filter((report) => visible === null || visible.has(report.sourceId));
}

/** Estimates when a quota reaches 100% under a linear observed pace; returns null when unavailable. */
export function predictUsageExhaustionAt(
  window: { readonly usedPct?: number | null; readonly resetsAt?: string | null; readonly durationSeconds?: number | null },
  nowMs: number,
): number | null {
  const used = window.usedPct;
  const duration = window.durationSeconds;
  const resetMs = window.resetsAt ? Date.parse(window.resetsAt) : NaN;
  if (!Number.isFinite(used) || !Number.isFinite(duration) || !Number.isFinite(resetMs) || used == null || duration == null || used <= 0 || duration <= 0) return null;
  const startMs = resetMs - duration * 1000;
  const elapsedMs = Math.max(1, Math.min(duration * 1000, nowMs - startMs));
  const projectedMs = startMs + (elapsedMs * 100 / used);
  return projectedMs < resetMs ? projectedMs : null;
}

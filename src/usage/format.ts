import type {
  UsageBalanceDto,
  UsageDetailDto,
  UsageReportEntryDto,
  UsageWindowDto,
} from "lyrel-native";
import type { UsageDisplayMode } from "./options";

/** Effective display metrics extracted from a report (or its preserved `lastSuccessful`). */
export interface ExtractedReportMetrics {
  readonly usingLastSuccessful: boolean;
  readonly planLabel: string | null;
  readonly observedAt: string | null;
  readonly windows: UsageWindowDto[];
  readonly balances: UsageBalanceDto[];
  readonly details: UsageDetailDto[];
}

/** Deterministic width-adaptive sidebar footer layout. */
export interface SidebarFoldLayout {
  readonly lines: 1 | 2;
  readonly showLabels: boolean;
  readonly showMeters: boolean;
  readonly maxVisibleItems: number;
}

/**
 * Joins `providerInstances[].label` with `" · "`, falling back to `sourceLabel`.
 */
export function formatUsageSourceName(report: UsageReportEntryDto): string {
  const labels = (report.providerInstances ?? [])
    .map((inst) => inst.label.trim())
    .filter((label) => label.length > 0);
  if (labels.length > 0) {
    return labels.join(" · ");
  }
  return report.sourceLabel;
}

/** Clamps a percentage into `[0, 100]`, coercing invalid values to `0`. */
export function clampPct(value: number | null | undefined): number {
  if (typeof value !== "number" || !Number.isFinite(value)) return 0;
  return Math.max(0, Math.min(100, value));
}

/** Formats a percentage rounded to whole integer (`max 0 decimals`), e.g. `"43%"`. */
export function formatPct(value: number | null | undefined): string {
  return `${Math.round(clampPct(value))}%`;
}

/** Resolves used percentage from either `usedPct` or `100 - remainingPct`. */
export function resolveUsedPct(window: Pick<UsageWindowDto, "usedPct" | "remainingPct">): number | null {
  if (typeof window.usedPct === "number" && Number.isFinite(window.usedPct)) {
    return clampPct(window.usedPct);
  }
  if (typeof window.remainingPct === "number" && Number.isFinite(window.remainingPct)) {
    return clampPct(100 - window.remainingPct);
  }
  return null;
}

/** Resolves remaining percentage from either `remainingPct` or `100 - usedPct`. */
export function resolveRemainingPct(window: Pick<UsageWindowDto, "usedPct" | "remainingPct">): number | null {
  if (typeof window.remainingPct === "number" && Number.isFinite(window.remainingPct)) {
    return clampPct(window.remainingPct);
  }
  if (typeof window.usedPct === "number" && Number.isFinite(window.usedPct)) {
    return clampPct(100 - window.usedPct);
  }
  return null;
}

/** Formats a quota window percentage in `"used"` or `"remaining"` display mode. */
export function formatDisplayPct(
  window: Pick<UsageWindowDto, "usedPct" | "remainingPct">,
  mode: "used" | "remaining" = "used",
): string | null {
  const pct = mode === "remaining" ? resolveRemainingPct(window) : resolveUsedPct(window);
  if (pct === null) return null;
  return formatPct(pct);
}

/**
 * Formats a 2-unit floored reset countdown matching Paseo `v0.22.4`:
 * - `2d 23h`, `4h 59m`, `37m`, `<1m`
 * - Special edge case: `days === 1 && hours === 0` renders `"24h"`.
 * - Returns `null` for missing, invalid, or past timestamps.
 */
export function formatResetLabel(
  resetsAt: string | null | undefined,
  nowMs: number = Date.now(),
): string | null {
  if (!resetsAt) return null;
  const targetMs = Date.parse(resetsAt);
  if (!Number.isFinite(targetMs)) return null;
  const remainingMs = targetMs - nowMs;
  if (remainingMs <= 0) return null;

  const totalMinutes = Math.floor(remainingMs / 60_000);
  if (totalMinutes < 1) return "<1m";

  const days = Math.floor(totalMinutes / (60 * 24));
  const hours = Math.floor((totalMinutes % (60 * 24)) / 60);
  const minutes = totalMinutes % 60;

  if (days === 1 && hours === 0) {
    return "24h";
  }
  if (days > 0) {
    return hours > 0 ? `${days}d ${hours}h` : `${days}d`;
  }
  if (hours > 0) {
    return minutes > 0 ? `${hours}h ${minutes}m` : `${hours}h`;
  }
  return `${minutes}m`;
}

/** Formats a concise deferred retry countdown (e.g. `"4m 12s"`, `"45s"`). */
export function formatDeferredRetryLabel(
  retryAt: string | null | undefined,
  nowMs: number = Date.now(),
): string | null {
  if (!retryAt) return null;
  const targetMs = Date.parse(retryAt);
  if (!Number.isFinite(targetMs)) return null;
  const remainingMs = targetMs - nowMs;
  if (remainingMs <= 0) return null;

  const totalSeconds = Math.max(1, Math.floor(remainingMs / 1000));
  const hours = Math.floor(totalSeconds / 3600);
  const minutes = Math.floor((totalSeconds % 3600) / 60);
  const seconds = totalSeconds % 60;

  if (hours > 0) {
    return minutes > 0 ? `${hours}h ${minutes}m` : `${hours}h`;
  }
  if (minutes > 0) {
    return seconds > 0 ? `${minutes}m ${seconds}s` : `${minutes}m`;
  }
  return `${seconds}s`;
}

function formatCompactNumber(value: number): string {
  const abs = Math.abs(value);
  const sign = value < 0 ? "-" : "";
  if (abs >= 1_000_000_000) {
    const scaled = Math.round((abs / 1_000_000_000) * 10) / 10;
    return `${sign}${stripTrailingZero(scaled)}B`;
  }
  if (abs >= 1_000_000) {
    const scaled = Math.round((abs / 1_000_000) * 10) / 10;
    return `${sign}${stripTrailingZero(scaled)}M`;
  }
  if (abs >= 1_000) {
    const scaled = Math.round((abs / 1_000) * 10) / 10;
    return `${sign}${stripTrailingZero(scaled)}K`;
  }
  return `${sign}${stripTrailingZero(Math.round(abs * 100) / 100)}`;
}

function stripTrailingZero(num: number): string {
  const str = String(num);
  return str.endsWith(".0") ? str.slice(0, -2) : str;
}

function formatWithCommas(numStr: string): string {
  const parts = numStr.split(".");
  parts[0] = parts[0].replace(/\B(?=(\d{3})+(?!\d))/g, ",");
  return parts.join(".");
}

function formatSmallUsd(abs: number): string {
  if (abs < 0.0001) {
    return "0.0001";
  }
  const fixed = abs.toFixed(4);
  // Preserve at least 2 decimal places, trim trailing zeros from places 3..4.
  const dot = fixed.indexOf(".");
  if (dot < 0) return fixed;
  const intPart = fixed.slice(0, dot);
  let frac = fixed.slice(dot + 1);
  while (frac.length > 2 && frac.endsWith("0")) {
    frac = frac.slice(0, -1);
  }
  return `${intPart}.${frac}`;
}

/**
 * Formats metered amounts for detail cards & modal views.
 * USD values strictly between `$0` and `$1` preserve up to **4 decimals**
 * (e.g. `$0.0123`, `$0.0001`) so small charges are never rounded to `$0.00`.
 */
export function formatAmount(value: number | null | undefined, unit: string): string {
  if (typeof value !== "number" || !Number.isFinite(value)) return "—";
  const normalizedUnit = unit.trim().toLowerCase();

  if (normalizedUnit === "usd") {
    const sign = value < 0 ? "-" : "";
    const abs = Math.abs(value);
    if (abs === 0) return "$0.00";
    if (abs < 1) {
      return `${sign}$${formatSmallUsd(abs)}`;
    }
    return `${sign}$${formatWithCommas(abs.toFixed(2))}`;
  }

  return `${formatCompactNumber(value)} ${unit}`;
}

/**
 * Compact amount formatter for narrow sidebar rows:
 * - Whole USD values omit `.00` (`$14`, `$0`)
 * - Fractional USD `>= $1` shows 2 decimals (`$12.50`)
 * - Large USD `>= $1000` compacts (`$1.2K`)
 * - Small USD `< $1` preserves up to 4 decimals (`$0.0123`)
 */
export function formatShortAmount(value: number | null | undefined, unit: string): string {
  if (typeof value !== "number" || !Number.isFinite(value)) return "—";
  const normalizedUnit = unit.trim().toLowerCase();

  if (normalizedUnit === "usd") {
    const sign = value < 0 ? "-" : "";
    const abs = Math.abs(value);
    if (abs === 0) return "$0";
    if (abs < 1) {
      return `${sign}$${formatSmallUsd(abs)}`;
    }
    if (abs >= 1_000) {
      return `${sign}$${formatCompactNumber(abs)}`;
    }
    const isWhole = Math.abs(abs - Math.round(abs)) < 1e-9;
    return isWhole ? `${sign}$${Math.round(abs)}` : `${sign}$${abs.toFixed(2)}`;
  }

  return formatCompactNumber(value);
}

/**
 * Deterministic width-adaptive sidebar footer folding rules:
 * 1. Wide width: 1 line, icons + labels + meters + values.
 * 2. Medium width: drops meters before labels (still 1 line).
 * 3. Narrow width: wraps up to **2 lines** max without meters.
 * 4. Very narrow width: drops labels and caps visible items at 2 lines.
 */
export function resolveSidebarFoldLayout(
  itemCount: number,
  availableWidth: number,
): SidebarFoldLayout {
  const count = Math.max(0, Math.floor(itemCount));
  if (count === 0) {
    return { lines: 1, showLabels: true, showMeters: false, maxVisibleItems: 0 };
  }
  const width = Number.isFinite(availableWidth) && availableWidth > 0 ? availableWidth : 240;

  // Thresholds calibrated for compact desktop sidebar widths (default ~272pt).
  const oneLineWithMetersNeed = count === 1 ? 156 : count * 124;
  if (width >= oneLineWithMetersNeed) {
    return {
      lines: 1,
      showLabels: true,
      showMeters: true,
      maxVisibleItems: Math.min(count, 2),
    };
  }

  const oneLineLabelsNeed = count === 1 ? 108 : count * 88;
  if (width >= oneLineLabelsNeed) {
    return {
      lines: 1,
      showLabels: true,
      showMeters: false,
      maxVisibleItems: Math.min(count, 2),
    };
  }

  if (count === 1) {
    return {
      lines: 1,
      showLabels: width >= 84,
      showMeters: false,
      maxVisibleItems: 1,
    };
  }

  if (width >= 112) {
    return {
      lines: 2,
      showLabels: true,
      showMeters: false,
      maxVisibleItems: Math.min(count, 2),
    };
  }

  return {
    lines: 2,
    showLabels: false,
    showMeters: false,
    maxVisibleItems: Math.min(count, 2),
  };
}

/**
 * Extracts active windows, balances, and details from a **Usage report**.
 * When `status !== "available"` (or during `refreshDeferred` / transient `error`)
 * and `lastSuccessful` is present, falls back to the preserved snapshot.
 */
export function extractReportMetrics(report: UsageReportEntryDto): ExtractedReportMetrics {
  const hasLiveData =
    report.status === "available" &&
    (report.windows.length > 0 || report.balances.length > 0 || report.details.length > 0);
  if (hasLiveData) {
    return {
      usingLastSuccessful: false,
      planLabel: report.planLabel ?? null,
      observedAt: report.observedAt ?? null,
      windows: report.windows,
      balances: report.balances,
      details: report.details,
    };
  }
  if (report.lastSuccessful) {
    return {
      usingLastSuccessful: true,
      planLabel: report.lastSuccessful.planLabel ?? null,
      observedAt: report.lastSuccessful.observedAt ?? null,
      windows: report.lastSuccessful.windows,
      balances: report.lastSuccessful.balances,
      details: report.lastSuccessful.details,
    };
  }
  return {
    usingLastSuccessful: false,
    planLabel: report.planLabel ?? null,
    observedAt: report.observedAt ?? null,
    windows: report.windows,
    balances: report.balances,
    details: report.details,
  };
}

/** Picks the primary summary metric text (window pct or compact balance) for sidebar/cards. */
export function pickPrimarySummaryMetric(
  report: UsageReportEntryDto,
  mode: UsageDisplayMode = "used",
): { label: string; valueText: string; usedPct: number | null; tone: string } | null {
  const metrics = extractReportMetrics(report);
  const summaryWindow =
    metrics.windows.find((w) => w.summary) ?? metrics.windows[0] ?? null;
  if (summaryWindow) {
    const pct = resolveUsedPct(summaryWindow);
    if (pct !== null) {
      return {
        label: summaryWindow.shortLabel ?? summaryWindow.label,
        valueText: formatDisplayPct(summaryWindow, mode) ?? formatPct(pct),
        usedPct: pct,
        tone: summaryWindow.tone ?? "default",
      };
    }
  }
  const balance = metrics.balances[0] ?? null;
  if (balance) {
    const raw =
      typeof balance.remaining === "number" && Number.isFinite(balance.remaining)
        ? balance.remaining
        : typeof balance.used === "number" && Number.isFinite(balance.used)
          ? balance.used
          : balance.limit ?? null;
    const pct =
      typeof balance.used === "number" &&
      typeof balance.limit === "number" &&
      balance.limit > 0
        ? clampPct((balance.used / balance.limit) * 100)
        : null;
    if (raw !== null) {
      return {
        label: balance.shortLabel ?? balance.label,
        valueText: formatShortAmount(raw, balance.unit),
        usedPct: pct,
        tone: balance.tone ?? "default",
      };
    }
  }
  return null;
}

/** Maps a daemon tone or utilization percentage to a `src/ui/` `StatusPill` tone. */
export function resolveUsageStatusTone(
  tone: string | null | undefined,
  usedPct?: number | null,
): "success" | "warning" | "destructive" | "info" | "muted" {
  if (tone === "danger") return "destructive";
  if (tone === "warning") return "warning";
  if (tone === "ok") return "success";
  if (typeof usedPct === "number" && Number.isFinite(usedPct)) {
    if (usedPct >= 95) return "destructive";
    if (usedPct >= 80) return "warning";
  }
  return "info";
}

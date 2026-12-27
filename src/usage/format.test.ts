import { expect, test } from "nsh/test";
import type { UsageReportEntryDto } from "lyrel-native";
import {
  clampPct,
  extractReportMetrics,
  formatAmount,
  formatDeferredRetryLabel,
  formatDisplayPct,
  formatPct,
  formatResetLabel,
  formatShortAmount,
  formatUsageSourceName,
  resolveSidebarFoldLayout,
} from "./format";

function makeReport(overrides: Partial<UsageReportEntryDto>): UsageReportEntryDto {
  return {
    id: "rep_1",
    accountLabel: "Work",
    fetchedAt: "2026-12-27T12:00:00.000Z",
    sourceId: "claude",
    sourceLabel: "Claude",
    icon: "claude",
    defaultEnabled: true,
    providerInstances: [],
    refresh: "automatic",
    status: "available",
    planLabel: "Max",
    observedAt: "2026-12-27T12:00:00.000Z",
    windows: [],
    balances: [],
    details: [],
    problem: null,
    error: null,
    retryAt: null,
    successfulAt: "2026-12-27T12:00:00.000Z",
    refreshDeferred: null,
    lastSuccessful: null,
    loginErrors: [],
    ...overrides,
  };
}

test("formatUsageSourceName joins providerInstances labels with middle dot or falls back to sourceLabel", () => {
  expect(formatUsageSourceName(makeReport({ sourceLabel: "Claude", providerInstances: [] }))).toBe(
    "Claude",
  );
  expect(
    formatUsageSourceName(
      makeReport({
        sourceLabel: "Claude",
        providerInstances: [
          { id: "p1", label: "Claude Personal" },
          { id: "p2", label: "Claude Work" },
        ],
      }),
    ),
  ).toBe("Claude Personal · Claude Work");
  expect(
    formatUsageSourceName(
      makeReport({
        sourceLabel: "OpenRouter",
        providerInstances: [{ id: "p1", label: "   " }],
      }),
    ),
  ).toBe("OpenRouter");
});

test("clampPct and formatPct clamp safely and round to zero decimals", () => {
  expect(clampPct(-12)).toBe(0);
  expect(clampPct(145)).toBe(100);
  expect(clampPct(42.6)).toBe(42.6);
  expect(clampPct(null)).toBe(0);
  expect(clampPct(undefined)).toBe(0);
  expect(clampPct(Number.NaN)).toBe(0);

  expect(formatPct(42.6)).toBe("43%");
  expect(formatPct(0)).toBe("0%");
  expect(formatPct(100)).toBe("100%");
  expect(formatPct(-5)).toBe("0%");
  expect(formatPct(120)).toBe("100%");

  expect(formatDisplayPct({ usedPct: 37.2, remainingPct: 62.8 }, "used")).toBe("37%");
  expect(formatDisplayPct({ usedPct: 37.2, remainingPct: 62.8 }, "remaining")).toBe("63%");
  expect(formatDisplayPct({ usedPct: 30, remainingPct: null }, "remaining")).toBe("70%");
  expect(formatDisplayPct({ usedPct: null, remainingPct: 25 }, "used")).toBe("75%");
});

test("formatResetLabel formats 2-unit floored countdowns with exact 24h edge case", () => {
  const now = Date.parse("2026-12-27T12:00:00.000Z");

  // 2d 23h 59m -> "2d 23h"
  expect(
    formatResetLabel(new Date(now + ((2 * 24 + 23) * 60 + 59) * 60_000).toISOString(), now),
  ).toBe("2d 23h");

  // days === 1 && hours === 0 -> "24h"
  expect(
    formatResetLabel(new Date(now + (24 * 60 + 15) * 60_000).toISOString(), now),
  ).toBe("24h");

  // 4h 59m 40s -> "4h 59m"
  expect(
    formatResetLabel(new Date(now + ((4 * 60 + 59) * 60 + 40) * 1000).toISOString(), now),
  ).toBe("4h 59m");

  // 37m 55s -> "37m"
  expect(
    formatResetLabel(new Date(now + (37 * 60 + 55) * 1000).toISOString(), now),
  ).toBe("37m");

  // 20s -> "<1m"
  expect(formatResetLabel(new Date(now + 20_000).toISOString(), now)).toBe("<1m");

  // Exact day boundary with hours > 0 -> "1d 5h"
  expect(
    formatResetLabel(new Date(now + (29 * 60 + 10) * 60_000).toISOString(), now),
  ).toBe("1d 5h");

  // Past or invalid -> null
  expect(formatResetLabel(new Date(now - 5_000).toISOString(), now)).toBeNull();
  expect(formatResetLabel("not-a-date", now)).toBeNull();
  expect(formatResetLabel(null, now)).toBeNull();
});

test("formatDeferredRetryLabel formats concise retry countdown", () => {
  const now = Date.parse("2026-12-27T12:00:00.000Z");
  expect(formatDeferredRetryLabel(new Date(now + 4 * 60_000 + 12_000).toISOString(), now)).toBe(
    "4m 12s",
  );
  expect(formatDeferredRetryLabel(new Date(now + 45_000).toISOString(), now)).toBe("45s");
  expect(formatDeferredRetryLabel(new Date(now - 1_000).toISOString(), now)).toBeNull();
});

test("formatAmount preserves up to 4 decimals for USD under $1 and never rounds to $0.00", () => {
  expect(formatAmount(0.0123, "usd")).toBe("$0.0123");
  expect(formatAmount(0.0004, "usd")).toBe("$0.0004");
  expect(formatAmount(0.012, "usd")).toBe("$0.012");
  expect(formatAmount(0.5, "usd")).toBe("$0.50");
  expect(formatAmount(0.00001, "usd")).toBe("$0.0001");
  expect(formatAmount(0, "usd")).toBe("$0.00");
  expect(formatAmount(14, "usd")).toBe("$14.00");
  expect(formatAmount(12.5, "usd")).toBe("$12.50");
  expect(formatAmount(1250.75, "usd")).toBe("$1,250.75");

  expect(formatAmount(1234, "tokens")).toBe("1.2K tokens");
  expect(formatAmount(2_500_000, "tokens")).toBe("2.5M tokens");
  expect(formatAmount(450, "credits")).toBe("450 credits");
});

test("formatShortAmount omits .00 on whole USD and compacts thousands for sidebar", () => {
  expect(formatShortAmount(14, "usd")).toBe("$14");
  expect(formatShortAmount(12.5, "usd")).toBe("$12.50");
  expect(formatShortAmount(1200, "usd")).toBe("$1.2K");
  expect(formatShortAmount(14500, "usd")).toBe("$14.5K");
  expect(formatShortAmount(0.0123, "usd")).toBe("$0.0123");
  expect(formatShortAmount(0, "usd")).toBe("$0");
  expect(formatShortAmount(1500, "tokens")).toBe("1.5K");
  expect(formatShortAmount(2_000_000, "tokens")).toBe("2M");
});

test("resolveSidebarFoldLayout deterministically drops meters then labels and caps at 2 lines", () => {
  // Single item fits generously -> 1 line with labels & meters.
  expect(resolveSidebarFoldLayout(1, 260)).toEqual({
    lines: 1,
    showLabels: true,
    showMeters: true,
    maxVisibleItems: 1,
  });

  // Two items in wide sidebar -> 1 line with labels & meters.
  expect(resolveSidebarFoldLayout(2, 260)).toEqual({
    lines: 1,
    showLabels: true,
    showMeters: true,
    maxVisibleItems: 2,
  });

  // Medium sidebar with 2 items -> drops meters before labels.
  expect(resolveSidebarFoldLayout(2, 190)).toEqual({
    lines: 1,
    showLabels: true,
    showMeters: false,
    maxVisibleItems: 2,
  });

  // Narrow sidebar with 2 items -> wraps to 2 lines (never > 2).
  expect(resolveSidebarFoldLayout(2, 120).lines).toBe(2);
  expect(resolveSidebarFoldLayout(2, 120).showMeters).toBe(false);

  // Very narrow sidebar with 3 items -> capped at 2 lines & drops labels.
  const veryNarrow = resolveSidebarFoldLayout(3, 96);
  expect(veryNarrow.lines).toBe(2);
  expect(veryNarrow.showLabels).toBe(false);
  expect(veryNarrow.showMeters).toBe(false);
  expect(veryNarrow.maxVisibleItems).toBeLessThanOrEqual(2);
});

test("extractReportMetrics falls back to lastSuccessful when refreshDeferred or error preserves snapshot", () => {
  const report = makeReport({
    status: "error",
    error: "HTTP 429",
    windows: [],
    balances: [],
    lastSuccessful: {
      fetchedAt: "2026-12-27T11:30:00.000Z",
      planLabel: "Pro",
      observedAt: "2026-12-27T11:30:00.000Z",
      windows: [{ id: "5h", label: "5-hour", shortLabel: "5h", summary: true, usedPct: 64 }],
      balances: [{ id: "extra", label: "Extra", unit: "usd", used: 0.0123 }],
      details: [],
    },
  });

  const metrics = extractReportMetrics(report);
  expect(metrics.usingLastSuccessful).toBe(true);
  expect(metrics.planLabel).toBe("Pro");
  expect(metrics.windows).toHaveLength(1);
  expect(metrics.windows[0].id).toBe("5h");
  expect(metrics.balances).toHaveLength(1);
  expect(metrics.balances[0].used).toBe(0.0123);
});

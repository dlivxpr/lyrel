import { expect, test } from "nsh/test";
import type { UsageReportEntryDto } from "lyrel-native";
import {
  choosePinnedUsageLayout,
  compactShortLabel,
  effectiveUsagePins,
  estimatePinnedUsageWidths,
  resolvePinnedUsage,
  shortBalanceText,
  toggleUsagePinSelection,
  usageSourceTags,
} from "./pinned";

function makeReport(overrides: Partial<UsageReportEntryDto>): UsageReportEntryDto {
  return {
    id: "rep_1",
    accountLabel: "Work",
    fetchedAt: "2026-12-31T08:00:00.000Z",
    sourceId: "omp",
    sourceLabel: "Oh My Pi",
    icon: "omp",
    defaultEnabled: true,
    providerInstances: [],
    refresh: "automatic",
    status: "available",
    planLabel: null,
    observedAt: "2026-12-31T08:00:00.000Z",
    windows: [],
    balances: [],
    details: [],
    problem: null,
    error: null,
    retryAt: null,
    successfulAt: "2026-12-31T08:00:00.000Z",
    refreshDeferred: null,
    lastSuccessful: null,
    loginErrors: [],
    ...overrides,
  };
}

test("effectiveUsagePins auto-selects summary windows when pins === null and respects explicit empty array", () => {
  const reports = [
    makeReport({
      id: "rep_kimi",
      sourceId: "omp",
      windows: [
        { id: "wk", label: "Weekly", shortLabel: "wk", summary: true, usedPct: 0, remainingPct: 100 },
        { id: "5h", label: "5-hour", shortLabel: "5h", summary: true, usedPct: 0, remainingPct: 100 },
        { id: "extra", label: "Extra", shortLabel: "ex", summary: false, usedPct: 15, remainingPct: 85 },
      ],
    }),
    makeReport({
      id: "rep_agy",
      sourceId: "antigravity",
      sourceLabel: "Antigravity",
      icon: "antigravity",
      windows: [
        { id: "gemini-5h", label: "Gemini · 5h", shortLabel: "Gemini 5h", summary: false, usedPct: 2, remainingPct: 98 },
        { id: "gemini-wk", label: "Gemini · Weekly", shortLabel: "Gemini wk", summary: false, usedPct: 56, remainingPct: 44 },
      ],
    }),
  ];

  // null follows defaults: summary windows on Kimi + first window fallback on Antigravity.
  expect(effectiveUsagePins(null, reports)).toEqual([
    { sourceId: "omp", windowId: "wk" },
    { sourceId: "omp", windowId: "5h" },
    { sourceId: "antigravity", windowId: "gemini-5h" },
  ]);

  // Explicit [] disables all pins.
  expect(effectiveUsagePins([], reports)).toEqual([]);

  // First edit snapshots defaults before toggling one window off.
  const afterToggle = toggleUsagePinSelection(null, { sourceId: "omp", windowId: "5h" }, reports);
  expect(afterToggle).toEqual([
    { sourceId: "omp", windowId: "wk" },
    { sourceId: "antigravity", windowId: "gemini-5h" },
  ]);
});

test("usageSourceTags disambiguates only when >=2 displayed accounts share a sourceId", () => {
  const single = [makeReport({ id: "r1", sourceId: "claude", sourceLabel: "Claude", accountLabel: "Work" })];
  expect(usageSourceTags(single).size).toBe(0);

  const pair = [
    makeReport({
      id: "r1",
      sourceId: "claude",
      sourceLabel: "Claude",
      providerInstances: [{ id: "p1", label: "Claude Personal" }],
    }),
    makeReport({
      id: "r2",
      sourceId: "claude",
      sourceLabel: "Claude",
      providerInstances: [{ id: "p2", label: "Claude Work" }],
    }),
  ];
  const tags = usageSourceTags(pair);
  expect(tags.get("r1")).toBe("Personal");
  expect(tags.get("r2")).toBe("Work");

  const dupes = [
    makeReport({ id: "a", sourceId: "omp", sourceLabel: "Oh My Pi", accountLabel: "Kimi" }),
    makeReport({ id: "b", sourceId: "omp", sourceLabel: "Oh My Pi", accountLabel: "Kimi" }),
  ];
  const numTags = usageSourceTags(dupes);
  expect(numTags.get("a")).toBe("1");
  expect(numTags.get("b")).toBe("2");
});

test("compactShortLabel and shortBalanceText match Paseo formatting", () => {
  expect(compactShortLabel("5h")).toBe("5h");
  expect(compactShortLabel("Gemini wk")).toBe("wk");
  expect(compactShortLabel("monthly")).toBe("mo");
  expect(compactShortLabel("Custom")).toBe("");

  expect(shortBalanceText({ id: "b1", label: "Extra", used: 14, limit: 50, unit: "usd" })).toBe("$14/$50");
  expect(shortBalanceText({ id: "b2", label: "Credit", remaining: 1200, unit: "usd" })).toBe("$1.2K");
  expect(shortBalanceText({ id: "b3", label: "Empty", limit: 50, unit: "usd" })).toBeNull();
});

test("choosePinnedUsageLayout selects meters -> labels -> compact -> values -> wrapped", () => {
  const reports = [
    makeReport({
      id: "r1",
      sourceId: "antigravity",
      sourceLabel: "Antigravity",
      windows: [
        { id: "g5h", label: "Gemini · 5h", shortLabel: "Gemini 5h", summary: true, usedPct: 12 },
        { id: "gwk", label: "Gemini · Weekly", shortLabel: "Gemini wk", summary: true, usedPct: 34 },
      ],
    }),
  ];
  const sources = resolvePinnedUsage(reports, null);
  expect(sources).toHaveLength(1);
  expect(sources[0]!.tag).toBeNull();
  const w = estimatePinnedUsageWidths(sources);

  expect(choosePinnedUsageLayout({ available: w.labelsWidth + w.meterCount * 24, ...w })).toBe("meters");
  expect(choosePinnedUsageLayout({ available: w.labelsWidth, ...w })).toBe("labels");
  expect(choosePinnedUsageLayout({ available: w.compactWidth, ...w })).toBe("compact");
  expect(choosePinnedUsageLayout({ available: w.valuesWidth, ...w })).toBe("values");
  expect(choosePinnedUsageLayout({ available: w.valuesWidth - 1, ...w })).toBe("wrapped");
  expect(choosePinnedUsageLayout({ available: null, ...w })).toBeNull();
});

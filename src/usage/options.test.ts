import { expect, test } from "nsh/test";
import { buildSampleUsageReports } from "./UsageTestFixture";
import {
  predictUsageExhaustionAt,
  projectUsageReports,
  resolveUsageHostId,
  usageSourceOptions,
} from "./options";

test("usage options project host, source visibility, and deterministic ordering", () => {
  const reports = buildSampleUsageReports();
  expect(resolveUsageHostId("missing", [{ hostId: "a" }, { hostId: "b", state: "connected" }])).toBe("b");
  expect(resolveUsageHostId("a", [{ hostId: "a" }, { hostId: "b", state: "connected" }])).toBe("a");
  expect(usageSourceOptions(reports, ["codex", "claude"])).toEqual([
    { id: "antigravity", label: "Antigravity", visible: false },
    { id: "claude", label: "Claude", visible: true },
    { id: "codex", label: "Codex", visible: true },
    { id: "cursor", label: "Cursor", visible: false },
    { id: "minimax", label: "MiniMax", visible: false },
    { id: "openrouter-host", label: "OpenRouter", visible: false },
  ]);
  expect(projectUsageReports(reports, { visibleSourceIds: ["claude"] }).map((r) => r.id)).toEqual(["rep_claude_work"]);
});

test("usage pace projection only predicts exhaustion before reset", () => {
  const now = Date.parse("2026-12-27T12:00:00.000Z");
  const reset = new Date(now + 4 * 60 * 60_000).toISOString();
  expect(predictUsageExhaustionAt({ usedPct: 80, durationSeconds: 8 * 60 * 60, resetsAt: reset }, now)).toBeGreaterThan(now);
  expect(predictUsageExhaustionAt({ usedPct: 100, durationSeconds: 8 * 60 * 60, resetsAt: reset }, now)).toBeGreaterThanOrEqual(now);
  expect(predictUsageExhaustionAt({ usedPct: null, durationSeconds: 100, resetsAt: reset }, now)).toBe(null);
});

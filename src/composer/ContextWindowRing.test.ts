import { expect, test } from "nsh/test";
import { contextArcPath, projectContextWindow } from "./ContextWindowRing";

test("context projection applies token thresholds and clamps overflow", () => {
  expect(projectContextWindow(10_000, 4_000, 100_000)).toEqual({
    usedTokens: 14_000,
    maxTokens: 100_000,
    ratio: 0.14,
    percent: 14,
    tone: "muted",
  });
  expect(projectContextWindow(70_000, 1, 100_000).tone).toBe("warning");
  expect(projectContextWindow(90_000, 20_000, 100_000).percent).toBe(100);
  expect(projectContextWindow(90_000, 20_000, 100_000).tone).toBe("danger");
  expect(projectContextWindow(20, 20, 0).ratio).toBe(0);
});

test("context arc path uses exact start, large-arc and full-circle geometry", () => {
  expect(contextArcPath(0)).toBe("");
  expect(contextArcPath(0.25)).toContain("M 8 1");
  expect(contextArcPath(0.75)).toContain("A 7 7 0 1 1");
  const full = contextArcPath(1);
  expect(full).toContain("A 7 7 0 1 1 8 15");
  expect(full).toContain("A 7 7 0 1 1 8 1");

  const compact14 = contextArcPath(1, 5, 7);
  expect(compact14).toContain("M 7 2");
  expect(compact14).toContain("A 5 5 0 1 1 7 12");
});

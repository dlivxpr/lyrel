import { expect, test } from "nsh/test";
import {
  detectLocalBranchCollision,
  extractPluginWorkspaceLabels,
  filterExternalWorktrees,
  normalizeForgeChangeRequestNumber,
} from "./workspace_creation_model";

test("normalizeForgeChangeRequestNumber parses positive integers with optional # or ! prefix", () => {
  expect(normalizeForgeChangeRequestNumber("42")).toBe(42);
  expect(normalizeForgeChangeRequestNumber("#123")).toBe(123);
  expect(normalizeForgeChangeRequestNumber("!7")).toBe(7);
  expect(normalizeForgeChangeRequestNumber("0")).toBe(null);
  expect(normalizeForgeChangeRequestNumber("-5")).toBe(null);
  expect(normalizeForgeChangeRequestNumber("abc")).toBe(null);
  expect(normalizeForgeChangeRequestNumber("12.5")).toBe(null);
});

test("detectLocalBranchCollision matches local branches, refs/heads prefixes, and checked-out worktrees", () => {
  const branches = ["main", "refs/heads/feature/auth"];
  const worktrees = [
    {
      path: "/repo/wt-hotfix",
      branch: "hotfix/urgent",
      isMain: false,
      managed: true,
      dirty: false,
      detached: false,
      locked: false,
      prunable: false,
    },
  ];
  expect(detectLocalBranchCollision("main", branches, worktrees)).toBe(true);
  expect(detectLocalBranchCollision("feature/auth", branches, worktrees)).toBe(true);
  expect(detectLocalBranchCollision("hotfix/urgent", branches, worktrees)).toBe(true);
  expect(detectLocalBranchCollision("feature/new", branches, worktrees)).toBe(false);
  expect(detectLocalBranchCollision("   ", branches, worktrees)).toBe(false);
});

test("filterExternalWorktrees returns only non-main unmanaged worktrees", () => {
  const list = [
    { path: "/repo", branch: "main", isMain: true, managed: false, dirty: false, detached: false, locked: false, prunable: false },
    { path: "/wt/managed", branch: "feat-1", isMain: false, managed: true, dirty: false, detached: false, locked: false, prunable: false },
    { path: "/wt/external", branch: "feat-2", isMain: false, managed: false, dirty: false, detached: false, locked: false, prunable: false },
  ];
  expect(filterExternalWorktrees(list).map((w) => w.path)).toEqual(["/wt/external"]);
});

test("extractPluginWorkspaceLabels deduplicates labels from options and metadata", () => {
  expect(
    extractPluginWorkspaceLabels(
      { label: "backend", labels: ["urgent", "backend"] },
      { label: " ", labels: ["urgent", "review"] },
    ),
  ).toEqual(["backend", "urgent", "review"]);
});

import { expect, test } from "nsh/test";
import { changeRequestQuery, fuzzyMatch } from "./command_center_search";
import type { DirectoryWorkspaceView } from "./directory_state";
import { normalizeShortcutOverride, shortcutConflicts } from "../store/shortcuts_store";
import { cycleWorkspaceIndex, orderRecentWorkspaces } from "../store/workspace_mru_store";

test("Ticket 05 fuzzy match prefers contiguous spans and rejects unmatched characters", () => {
  expect(fuzzyMatch("wOrk workspace", "Workspace")).toEqual([5, 6, 7, 8, 9, 10, 11, 12, 13]);
  expect(fuzzyMatch("Release Notes", "rln")).toEqual([0, 2, 8]);
  expect(fuzzyMatch("Release Notes", "tr")).toBe(null);
});

test("Ticket 05 Forge query keeps PR and MR numbers distinct", () => {
  expect(changeRequestQuery("  #42 ")).toEqual({ prefix: "#", number: 42 });
  expect(changeRequestQuery("!42")).toEqual({ prefix: "!", number: 42 });
  expect(changeRequestQuery("patch #42")).toBe(null);
  expect(changeRequestQuery("#42c")).toBe(null);
});

function workspace(hostId: string, workspaceId: string, updatedAt: string): DirectoryWorkspaceView {
  return { hostId, workspaceId, updatedAt, hostLabel: hostId, displayName: workspaceId, cwd: ".", labels: [], pinned: false, fromCache: false, serviceHealth: "idle" };
}

test("Ticket 05 MRU distinguishes hosts with identical workspace IDs and drops stale visits", () => {
  const local = workspace("local", "alpha", "2026-03-03");
  const remote = workspace("remote", "alpha", "2026-03-01");
  const noVisit = workspace("remote", "beta", "2026-03-02");
  expect(orderRecentWorkspaces([local, remote, noVisit], [
    { key: "old:alpha", visitedAt: 4 }, { key: "remote:alpha", visitedAt: 3 },
  ])).toEqual([remote, local, noVisit]);
  expect(cycleWorkspaceIndex(0, -1, 3)).toBe(2);
  expect(cycleWorkspaceIndex(2, 1, 3)).toBe(0);
});

test("Ticket 05 shortcut conflicts include common aliases and proper chord prefixes", () => {
  expect(shortcutConflicts("Control+Option+K", "alt+ctrl+k")).toBe(true);
  expect(shortcutConflicts("control+k", "ctrl+k shift+r")).toBe(true);
  expect(shortcutConflicts("ctrl+k shift+r", "ctrl+k shift+s")).toBe(false);
  expect(shortcutConflicts("ctrl+k", "")).toBe(false);
  expect(normalizeShortcutOverride("ctrl+q invalid-key")).toBe(null);
  expect(normalizeShortcutOverride("escape")).toBe(null);
});

import { expect, test } from "nsh/test";
import {
  changeRequestQuery,
  fuzzyMatch,
  mergeQuickOpenEntries,
  searchQuickOpenFiles,
} from "./command_center_search";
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

test("Slice C Quick Open: searchQuickOpenFiles queries directorySuggestions for deep files, normalizes Windows paths, and merges openTabs + MRU", async () => {
  const calls: Array<{ cwd: string; query: string }> = [];
  const results = await searchQuickOpenFiles({
    api: {
      async fileExplorerList() {
        throw new Error("should not call fileExplorerList when directorySuggestions succeeds");
      },
      async directorySuggestions(cwd, query) {
        calls.push({ cwd, query });
        return {
          payload: {
            entries: [
              { path: "packages\\app\\src\\editor\\EditorPanel.tsx", kind: "file" },
              { path: "./src/explorer/ExplorerSidebar.tsx", kind: "file" },
            ],
          },
        };
      },
    },
    cwd: "C:\\repo\\lyrel",
    query: "edpnl",
    recursive: true,
    openTabs: ["src\\editor\\EditorPanel.tsx"],
    mruFiles: ["src/editor/EditorPanel.tsx", "packages/app/src/editor/EditorPanel.tsx", "README.md"],
  });

  expect(calls).toEqual([{ cwd: "C:\\repo\\lyrel", query: "edpnl" }]);
  expect(results.map((r) => r.path)).toEqual([
    "src/editor/EditorPanel.tsx",
    "packages/app/src/editor/EditorPanel.tsx",
    "src/explorer/ExplorerSidebar.tsx",
  ]);
});

test("Slice C Quick Open: searchQuickOpenFiles gracefully falls back to fileExplorerList when directorySuggestions fails or is unavailable", async () => {
  const fallback = await searchQuickOpenFiles({
    api: {
      async fileExplorerList(_cwd, rel) {
        if (!rel) {
          return {
            entries: [
              { name: "src", path: "src", kind: "directory", size: 0, modifiedAt: "" },
              { name: "README.md", path: "README.md", kind: "file", size: 10, modifiedAt: "" },
            ],
          };
        }
        return {
          entries: [
            { name: "deep.ts", path: "src\\deep.ts", kind: "file", size: 5, modifiedAt: "" },
          ],
        };
      },
      async directorySuggestions() {
        throw new Error("daemon method unavailable");
      },
    },
    cwd: "/repo",
    query: "deep",
    recursive: true,
    openTabs: [],
    mruFiles: [],
  });

  expect(fallback.map((e) => e.path)).toEqual(["src", "README.md", "src/deep.ts"]);

  const merged = mergeQuickOpenEntries({
    openTabs: ["src\\main.ts"],
    mruFiles: ["src/main.ts", "docs/guide.md"],
    entries: [{ name: "guide.md", path: "docs/guide.md", kind: "file", size: 0, modifiedAt: "" }],
    query: "",
  });
  expect(merged.map((e) => e.path)).toEqual(["src/main.ts", "docs/guide.md"]);
});

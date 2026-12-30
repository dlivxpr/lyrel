import { expect, test } from "nsh/test";
import { Storage } from "nsh";
import {
  computePaneEdgeInsets,
  computePopOutPlacement,
  createDefaultDockLayout,
  DEFAULT_FOOTER_ITEMS,
  DEFAULT_HEADER_ITEMS,
  reorderSlots,
  resolveHostBadgeMode,
  resolveLabelsForWorkspace,
  shiftSlot,
  sortWorkspaces,
  setSidebarOpen,
  sidebarOpen,
  sidebarWidth,
  setSidebarWidth,
  hydrateShellConfig,
  SHELL_STORAGE_KEY,
  focusMode,
  setFocusMode,
  resetShellStore,
  selectedWorkspaceIds,
  toggleWorkspaceSelection,
  clearWorkspaceSelection,
  setSidebarGroupMode,
  sidebarGroupMode,
  setSidebarSortMode,
  sidebarSortMode,
  setSidebarDisplayPreferences,
  sidebarDisplayPreferences,
  persistShellConfig,
} from "./shell_store";

test("Sidebar grouping, five-sort persistence state, and Escape-equivalent batch clear stay deterministic", () => {
  resetShellStore();
  setSidebarGroupMode("status");
  setSidebarSortMode("statusChange");
  expect(sidebarGroupMode()).toBe("status");
  expect(sidebarSortMode()).toBe("statusChange");
  toggleWorkspaceSelection("host-a:workspace-1");
  toggleWorkspaceSelection("host-b:workspace-1");
  expect(selectedWorkspaceIds()).toEqual(["host-a:workspace-1", "host-b:workspace-1"]);
  clearWorkspaceSelection();
  expect(selectedWorkspaceIds()).toEqual([]);
});

test("Sidebar row settings survive reload without partial metadata edits overwriting other choices", async () => {
  resetShellStore();
  setSidebarDisplayPreferences({ metaRows: { labels: false, branch: true }, trailing: "diff" });
  setSidebarDisplayPreferences({ metaRows: { services: false }, ciStyle: "icon" });
  await persistShellConfig();

  resetShellStore();
  await hydrateShellConfig();
  expect(sidebarDisplayPreferences().metaRows.branch).toBe(true);
  expect(sidebarDisplayPreferences().metaRows.labels).toBe(false);
  expect(sidebarDisplayPreferences().metaRows.services).toBe(false);
  expect(sidebarDisplayPreferences().metaRows.host).toBe(true);
  expect(sidebarDisplayPreferences().trailing).toBe("diff");
  expect(sidebarDisplayPreferences().ciStyle).toBe("icon");
});

test("sidebar width clamps to 200-600 and Focus mode restores the prior sidebar visibility", () => {
  resetShellStore();
  setSidebarWidth(120);
  expect(sidebarWidth()).toBe(200);
  setSidebarWidth(999);
  expect(sidebarWidth()).toBe(600);
  setSidebarOpen(false);
  setFocusMode(true);
  expect(focusMode()).toBe(true);
  setSidebarOpen(true);
  setFocusMode(false);
  expect(focusMode()).toBe(false);
  expect(sidebarOpen()).toBe(false);
});

test("hydrating sidebar visibility does not overwrite the persisted sidebar width", async () => {
  resetShellStore();
  const persisted = {
    sidebarOpen: false,
    sidebarWidth: 547,
  };
  await Storage.setItem(SHELL_STORAGE_KEY, JSON.stringify(persisted));

  await hydrateShellConfig();

  const stored = JSON.parse((await Storage.getItem(SHELL_STORAGE_KEY)) ?? "{}");
  expect(stored.sidebarWidth).toBe(547);
  expect(sidebarWidth()).toBe(547);
  expect(sidebarOpen()).toBe(false);
});

test("Host badge 3-way gate requires multiple hosts, global toggle, and non-hidden host mode", () => {
  expect(resolveHostBadgeMode(1, true, "name")).toBe(null);
  expect(resolveHostBadgeMode(2, false, "name")).toBe(null);
  expect(resolveHostBadgeMode(2, true, "hidden")).toBe(null);
  expect(resolveHostBadgeMode(2, true, "name")).toBe("name");
  expect(resolveHostBadgeMode(2, true, "icon")).toBe("icon");
  expect(resolveHostBadgeMode(3, true, undefined)).toBe("name");
});

test("sorts workspaces by Last prompt descending with updatedAt fallback", () => {
  const sample = [
    {
      workspaceId: "ws_old_prompt",
      lastUserMessageAt: "2026-01-01T10:00:00Z",
      updatedAt: "2026-01-10T10:00:00Z",
    },
    {
      workspaceId: "ws_no_prompt_recent_update",
      lastUserMessageAt: null,
      updatedAt: "2026-01-05T10:00:00Z",
    },
    {
      workspaceId: "ws_newest_prompt",
      lastUserMessageAt: "2026-01-06T10:00:00Z",
      updatedAt: "2026-01-06T10:00:00Z",
    },
  ];

  expect(sortWorkspaces(sample, "lastPrompt").map((w) => w.workspaceId)).toEqual([
    "ws_newest_prompt",
    "ws_no_prompt_recent_update",
    "ws_old_prompt",
  ]);
  expect(sortWorkspaces(sample, "updatedAt").map((w) => w.workspaceId)).toEqual([
    "ws_old_prompt",
    "ws_newest_prompt",
    "ws_no_prompt_recent_update",
  ]);
});

test("resolves same-named workspace labels independently per Host", () => {
  const merged = [
    { key: "hostA:backend", hostId: "hostA", name: "backend", color: "blue" },
    { key: "hostB:backend", hostId: "hostB", name: "backend", color: "red" },
    { key: "hostA:urgent", hostId: "hostA", name: "urgent", color: "amber" },
  ];

  const onA = resolveLabelsForWorkspace("hostA", ["backend", "urgent"], merged);
  const onB = resolveLabelsForWorkspace("hostB", ["backend"], merged);
  expect(onA.map((l) => l.color)).toEqual(["blue", "amber"]);
  expect(onB.map((l) => l.color)).toEqual(["red"]);
});

test("reorders and shifts sidebar header and footer items cleanly", () => {
  const reordered = reorderSlots(DEFAULT_HEADER_ITEMS, "sort", "search");
  expect(reordered.map((i) => i.id)).toEqual(["sort", "search", "newWorkspace", "hostFilter"]);

  const shifted = shiftSlot(DEFAULT_FOOTER_ITEMS, "gallery", -1);
  expect(shifted.map((i) => i.id)).toEqual(["usage", "gallery", "settings", "connectionStatus"]);
});

test("pop-out placement uses screenPoint when present and centered offset fallback on Linux null", () => {
  expect(computePopOutPlacement({ x: 420.4, y: 180.7 }, 0)).toEqual({
    mode: "screenPoint",
    origin: { x: 420, y: 181 },
  });

  const first = computePopOutPlacement(null, 0);
  const second = computePopOutPlacement(null, 1);
  expect(first.mode).toBe("centeredFallback");
  expect(first.defaultPosition).toBe("center");
  expect(first.offset).toEqual({ x: 24, y: 24 });
  expect(second.offset).toEqual({ x: 48, y: 48 });
});

test("edge-pane inset calculation marks only outer panes touching window edges", () => {
  const base = createDefaultDockLayout();
  // Left dock open -> center group 2 does NOT touch left edge.
  expect(computePaneEdgeInsets(base, 2)).toEqual({
    touchesTop: true,
    touchesLeft: false,
    touchesRight: true,
  });
  expect(computePaneEdgeInsets(base, 10)).toEqual({
    touchesTop: true,
    touchesLeft: true,
    touchesRight: false,
  });

  // Split center into 3 horizontal panes with left & right docks closed.
  const splitLayout = {
    ...base,
    left: base.left ? { ...base.left, open: false } : null,
    right: base.right ? { ...base.right, open: false } : null,
    center: {
      type: "split" as const,
      id: 1,
      axis: "horizontal" as const,
      children: [
        { type: "tabs" as const, id: 101, panels: ["p1"], activeIndex: 0 },
        { type: "tabs" as const, id: 102, panels: ["p2"], activeIndex: 0 },
        { type: "tabs" as const, id: 103, panels: ["p3"], activeIndex: 0 },
      ],
    },
  };
  expect(computePaneEdgeInsets(splitLayout, 101)).toEqual({
    touchesTop: true,
    touchesLeft: true,
    touchesRight: false,
  });
  expect(computePaneEdgeInsets(splitLayout, 102)).toEqual({
    touchesTop: true,
    touchesLeft: false,
    touchesRight: false,
  });
  expect(computePaneEdgeInsets(splitLayout, 103)).toEqual({
    touchesTop: true,
    touchesLeft: false,
    touchesRight: true,
  });
});

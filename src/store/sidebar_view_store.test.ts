import { expect, test } from "nsh/test";
import type { DirectoryWorkspaceView } from "../components/directory_state";
import { DEFAULT_SIDEBAR_DISPLAY_PREFERENCES } from "./shell_store";
import {
  filterSidebarWorkspaces,
  projectPinnedWorkspaces,
  projectSidebarGroups,
  projectSidebarWorkspaceDisplay,
  resolveSidebarWorkspaceLeadingState,
  SIDEBAR_LEADING_STATE_PRIORITY,
  sidebarWorkspaceTitle,
  sortSidebarWorkspaces,
} from "./sidebar_view_store";

function workspace(id: string, fields: Partial<DirectoryWorkspaceView> = {}): DirectoryWorkspaceView {
  return {
    hostId: "host-a",
    hostLabel: "Host A",
    workspaceId: id,
    projectId: "project-a",
    displayName: id,
    title: null,
    cwd: `/repo/${id}`,
    labels: [],
    pinned: false,
    fromCache: false,
    serviceHealth: "idle",
    updatedAt: `2026-01-0${id === "one" ? "1" : "2"}T00:00:00Z`,
    ...fields,
  };
}

test("Sidebar filter projection composes Host, Project, label, background, and archive constraints", () => {
  const rows = [
    workspace("one", { labels: ["Review"] }),
    workspace("two", { hostId: "host-b", projectId: "project-b" }),
    workspace("three", { kind: "background" }),
    workspace("four", { archivedAt: "2026-01-01T00:00:00Z" }),
  ];
  expect(filterSidebarWorkspaces(rows, { hostIds: ["host-a"], projectIds: ["project-a"], labels: ["review"], showBackground: false }).map((row) => row.workspaceId)).toEqual(["one"]);
});

test("Sidebar manual order is stable and pinned rows cap at twenty", () => {
  const rows = [workspace("a"), workspace("b"), workspace("c")];
  expect(sortSidebarWorkspaces(rows, "manual", ["c", "a"]).map((row) => row.workspaceId)).toEqual(["c", "a", "b"]);
  const pinnedRows = Array.from({ length: 22 }, (_, index) => workspace(`p${index}`, { pinned: true }));
  expect(projectPinnedWorkspaces(pinnedRows).rows).toHaveLength(20);
  expect(projectPinnedWorkspaces(pinnedRows).hasMore).toBe(true);
});

test("Sidebar groups retain active and non-done rows past the default cap and select branch titles", () => {
  const rows = Array.from({ length: 9 }, (_, index) => workspace(`w${index}`, {
    kind: index < 8 ? "agent" : "terminal",
    status: index < 8 ? "done" : "running",
    branch: `branch-${index}`,
  }));
  const groups = projectSidebarGroups(rows, [], { groupMode: "status", sortMode: "manual", manualOrder: rows.map((row) => row.workspaceId), activeWorkspaceId: "w7" });
  expect(groups[0]?.workspaceIds.length).toBeGreaterThan(7);
  expect(sidebarWorkspaceTitle(rows[0]!, "branch")).toBe("branch-0");
});

test("Sidebar row can show icon-only checks with the change request hidden and avoid repeating the branch title", () => {
  const row = workspace("topic", {
    title: "Refine metadata",
    branch: "sidebar/meta",
    changeRequest: { number: 87 },
    checksStatus: "failure",
  });
  const defaults = DEFAULT_SIDEBAR_DISPLAY_PREFERENCES;
  const display = projectSidebarWorkspaceDisplay(row, "branch", {
    ...defaults,
    metaRows: { ...defaults.metaRows, branch: true, pullRequest: false },
    ciStyle: "icon",
  });
  expect(display.title).toBe("sidebar/meta");
  expect(display.branch).toBe(null);
  expect(display.changeRequest).toBe(undefined);
  expect(display.checks).toBe("failure");
  expect(display.showCheckText).toBe(false);
  const withMetadata = projectSidebarWorkspaceDisplay(row, "title", {
    ...defaults,
    metaRows: { ...defaults.metaRows, branch: true, checks: false },
  });
  expect(withMetadata.branch).toBe("sidebar/meta");
  expect(withMetadata.changeRequest?.number).toBe(87);
  expect(withMetadata.checks).toBe(undefined);
});

test("Sidebar diff mode does not turn unavailable stats into zeroes or fall back to timestamps", () => {
  const lastPrompt = "2026-03-01T10:00:00Z";
  const row = workspace("one", { lastUserMessageAt: lastPrompt });
  const defaults = DEFAULT_SIDEBAR_DISPLAY_PREFERENCES;
  const diffPreferences = { ...defaults, trailing: "diff", pluginBadges: false } as const;
  const missingDiff = projectSidebarWorkspaceDisplay(row, "title", diffPreferences);
  expect(missingDiff.diff).toBe(undefined);
  expect(missingDiff.timestamp).toBe(undefined);
  expect(missingDiff.showPluginBadge).toBe(false);
  const changed = { ...row, diffStat: { additions: 0, deletions: 4 } };
  expect(projectSidebarWorkspaceDisplay(changed, "title", diffPreferences).diff).toEqual({ additions: 0, deletions: 4 });
  const timestamp = projectSidebarWorkspaceDisplay(changed, "title", defaults);
  expect(timestamp.timestamp).toBe(lastPrompt);
  expect(timestamp.diff).toBe(undefined);
});

test("Sidebar leading rail resolves Paseo priority: needs_input > failed > running > waiting > unread > idle", () => {
  expect(SIDEBAR_LEADING_STATE_PRIORITY).toEqual([
    "needs_input",
    "failed",
    "running",
    "waiting",
    "unread",
    "idle",
  ]);

  expect(
    resolveSidebarWorkspaceLeadingState(
      workspace("w1", { status: "running", unread: true, serviceHealth: "error" }),
      { unread: true, attentionReason: "permission_request" },
    ),
  ).toBe("needs_input");

  expect(
    resolveSidebarWorkspaceLeadingState(
      workspace("w2", { status: "running", unread: true }),
      { unread: true, attentionReason: "error" },
    ),
  ).toBe("failed");

  expect(
    resolveSidebarWorkspaceLeadingState(
      workspace("w3", { status: "running", unread: true }),
      { unread: true, attentionReason: "finished" },
    ),
  ).toBe("running");

  expect(
    resolveSidebarWorkspaceLeadingState(
      workspace("w4", { status: "waiting", unread: true }),
      { unread: true, attentionReason: null },
    ),
  ).toBe("waiting");

  expect(
    resolveSidebarWorkspaceLeadingState(
      workspace("w5", { status: "done", unread: true }),
      { unread: true, attentionReason: "finished" },
    ),
  ).toBe("unread");

  expect(
    resolveSidebarWorkspaceLeadingState(
      workspace("w6", { status: "done", unread: false }),
      { unread: false, attentionReason: null },
    ),
  ).toBe("idle");
});

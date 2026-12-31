import { expect, open, test } from "nsh/test";
import { buildSidebarFlatRows } from "./Sidebar";
import type { DirectoryProjectView, DirectoryWorkspaceView } from "./directory_state";
import { splitPathForDirectorySuggestions } from "../composer/ProjectWorkspaceDialogs";
import { ONBOARDING_STORAGE_KEY } from "../onboarding";

test("J02-F02: splitPathForDirectorySuggestions splits Windows paths into safe root + leaf query", () => {
  expect(
    splitPathForDirectorySuggestions("C:\\Users\\dlivx\\Temp\\demo"),
  ).toEqual({
    root: "C:\\Users\\dlivx\\Temp\\",
    query: "demo",
  });
  expect(
    splitPathForDirectorySuggestions("C:\\Users\\dlivx\\Temp\\"),
  ).toEqual({
    root: "C:\\Users\\dlivx\\Temp\\",
    query: "",
  });
  expect(splitPathForDirectorySuggestions("demo", "/workspace")).toEqual({
    root: "/workspace",
    query: "demo",
  });
});

const DESKTOP_OPTIONS = {
  platform: "windows" as const,
  width: 1280,
  height: 800,
};

test("J02-F03: buildSidebarFlatRows isolates collapse state per host and shows emptyFiltered when search misses", () => {
  const projects: DirectoryProjectView[] = [
    {
      hostId: "host-a",
      projectId: "prj_same",
      rootPath: "/repo",
      displayName: "Repo A",
      customName: null,
    },
    {
      hostId: "host-b",
      projectId: "prj_same",
      rootPath: "/repo",
      displayName: "Repo B",
      customName: null,
    },
  ];
  const workspaces: DirectoryWorkspaceView[] = [
    {
      hostId: "host-a",
      hostLabel: "Host A",
      workspaceId: "ws-1",
      projectId: "prj_same",
      displayName: "Alpha",
      title: "Alpha",
      kind: "directory",
      cwd: "/repo",
      branch: "main",
      archivedAt: null,
      pinned: false,
      updatedAt: "2026-12-28T00:00:00Z",
      labels: [],
      fromCache: false,
      serviceHealth: "idle",
    },
    {
      hostId: "host-b",
      hostLabel: "Host B",
      workspaceId: "ws-2",
      projectId: "prj_same",
      displayName: "Beta",
      title: "Beta",
      kind: "directory",
      cwd: "/repo",
      branch: "main",
      archivedAt: null,
      pinned: false,
      updatedAt: "2026-12-28T00:00:00Z",
      labels: [],
      fromCache: false,
      serviceHealth: "idle",
    },
  ];

  // Collapsing host-a:prj_same must NOT collapse host-b:prj_same
  const rows = buildSidebarFlatRows(
    workspaces,
    projects,
    true,
    { "host-a:prj_same": true },
    "No project",
  );
  const wsIds = rows.filter((r) => r.kind === "workspace").map((r) => r.ws.workspaceId);
  expect(wsIds).toEqual(["ws-2"]);

  // Active filter matching 0 workspaces when projects exist must show emptyFiltered row
  const emptyFiltered = buildSidebarFlatRows(
    [],
    projects,
    true,
    {},
    "No project",
    true,
  );
  expect(emptyFiltered.length).toBe(1);
  expect(emptyFiltered[0]?.kind).toBe("emptyFiltered");
});

test("J02-F03 UI: opening Add Project from empty card dismisses Display Preferences popover", async () => {
  const app = await open("../../App.tsx", {
    ...DESKTOP_OPTIONS,
    storage: {
      [ONBOARDING_STORAGE_KEY]: JSON.stringify({
        status: "skipped",
        currentStep: 0,
        updatedAtMs: 0,
      }),
    },
  });

  await app.waitFor("id:sidebar-empty-add-project-card");
  await app.press("label:Display preferences");
  await app.waitFor("id:sidebar-search-input");
  await app.press("id:sidebar-empty-add-project-card");
  await app.waitFor("id:add-project-dialog");
  await app.waitUntil(() => app.accessibility("id:sidebar-search-input") === null);
});

test("J02-F04: buildSidebarFlatRows caps project groups with groupMore, supports status grouping, and isolates Pinned during section collapse", () => {
  const projects: DirectoryProjectView[] = [
    {
      hostId: "host-a",
      projectId: "prj_1",
      rootPath: "/repo",
      displayName: "Repo One",
      customName: null,
    },
  ];
  const makeWs = (id: string, kind: DirectoryWorkspaceView["kind"], pinned = false): DirectoryWorkspaceView => ({
    hostId: "host-a",
    hostLabel: "Host A",
    workspaceId: id,
    projectId: "prj_1",
    displayName: `Workspace ${id}`,
    title: `Workspace ${id}`,
    kind,
    cwd: "/repo",
    branch: "main",
    archivedAt: null,
    pinned,
    updatedAt: "2026-12-28T00:00:00Z",
    labels: [],
    fromCache: false,
    serviceHealth: "idle",
  });

  const manyWorkspaces: DirectoryWorkspaceView[] = [
    makeWs("pinned-1", "directory", true),
    ...Array.from({ length: 9 }, (_, i) => makeWs(`done-${i + 1}`, "done", false)),
  ];

  const capped = buildSidebarFlatRows(manyWorkspaces, projects, true, {}, "No project", false, "project", false, {}, false);
  const moreRow = capped.find((r) => r.kind === "groupMore");
  expect(moreRow).toBeDefined();
  if (moreRow && moreRow.kind === "groupMore") {
    expect(moreRow.hiddenCount).toBe(2);
    expect(moreRow.expanded).toBe(false);
  }

  const expanded = buildSidebarFlatRows(
    manyWorkspaces,
    projects,
    true,
    {},
    "No project",
    false,
    "project",
    false,
    { "host-a:prj_1": true },
    false,
  );
  const expandedMore = expanded.find((r) => r.kind === "groupMore");
  expect(expandedMore?.kind === "groupMore" && expandedMore.expanded).toBe(true);
  expect(expanded.filter((r) => r.kind === "workspace").length).toBe(10);

  const sectionCollapsed = buildSidebarFlatRows(manyWorkspaces, projects, true, {}, "No project", false, "project", false, {}, true);
  expect(sectionCollapsed.filter((r) => r.kind === "workspace").map((r) => r.ws.workspaceId)).toEqual(["pinned-1"]);

  const statusGrouped = buildSidebarFlatRows(manyWorkspaces, projects, true, {}, "No project", false, "status", false, {}, false);
  expect(statusGrouped.some((r) => r.kind === "groupHeader" && r.statusBucket === "done")).toBe(true);
});

test("J02-F05 UI: Sidebar section toggle, Show background switch, and Plugins footer button work", async () => {
  const app = await open("../../App.tsx", {
    ...DESKTOP_OPTIONS,
    storage: {
      [ONBOARDING_STORAGE_KEY]: JSON.stringify({
        status: "skipped",
        currentStep: 0,
        updatedAtMs: 0,
      }),
    },
  });

  await app.waitFor("id:sidebar-section-workspaces-toggle");
  await app.waitFor("id:sidebar-empty-add-project-card");
  await app.press("id:sidebar-section-workspaces-toggle");
  await app.waitUntil(() => !app.shows("id:sidebar-empty-add-project-card"));
  await app.press("id:sidebar-section-workspaces-toggle");
  await app.waitFor("id:sidebar-empty-add-project-card");

  await app.press("label:Display preferences");
  await app.waitFor("id:sidebar-title-source-select");
  await app.waitFor("id:sidebar-show-background-switch");
  const beforeBg = app.accessibility("id:sidebar-show-background-switch")?.checked;
  await app.press("id:sidebar-show-background-switch");
  await app.waitUntil(() => app.accessibility("id:sidebar-show-background-switch")?.checked !== beforeBg);
  await app.keyboard.press("escape");

  await app.waitFor("id:sidebar-plugins-btn");
  await app.press("id:sidebar-plugins-btn");
  await app.waitFor("id:plugins-gallery-screen");
  await app.waitFor("id:plugin-tabs");
  await app.waitFor("id:plugin-search");
});

test("J02-F06: buildSidebarFlatRows emits inline New workspace row for empty projects unless filtering", () => {
  const projects: DirectoryProjectView[] = [
    {
      hostId: "host-a",
      projectId: "prj_empty",
      rootPath: "/empty",
      displayName: "Empty Project",
      customName: null,
    },
    {
      hostId: "host-a",
      projectId: "prj_active",
      rootPath: "/active",
      displayName: "Active Project",
      customName: null,
    },
  ];
  const activeWs: DirectoryWorkspaceView[] = [
    {
      hostId: "host-a",
      hostLabel: "Host A",
      workspaceId: "ws-1",
      projectId: "prj_active",
      displayName: "One",
      title: "One",
      kind: "directory",
      cwd: "/active",
      branch: "main",
      archivedAt: null,
      pinned: false,
      updatedAt: "2026-12-28T00:00:00Z",
      labels: [],
      fromCache: false,
      serviceHealth: "idle",
    },
  ];

  const rows = buildSidebarFlatRows(activeWs, projects, true, {}, "No project", false);
  expect(rows.some((r) => r.kind === "projectNewWorkspace" && r.projectId === "prj_empty")).toBe(true);
  expect(rows.some((r) => r.kind === "projectNewWorkspace" && r.projectId === "prj_active")).toBe(false);

  const filteredRows = buildSidebarFlatRows(activeWs, projects, true, {}, "No project", true);
  expect(filteredRows.some((r) => r.kind === "projectNewWorkspace")).toBe(false);
});

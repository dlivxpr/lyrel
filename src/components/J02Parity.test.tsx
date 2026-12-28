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

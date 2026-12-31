import { expect, open, test } from "nsh/test";
import type { AvailableProviderDto } from "lyrel-native";
import { draftStore, makeDraftKey } from "../composer/draft_store";
import { packageReviewDraftsToComposer } from "../diff/review_handoff";
import { addReviewDraft, clearReviewDrafts } from "../store/code_workflow_store";
import { createWorkflowStore } from "../automation/workflows/store";
import {
  codeFontFamily,
  codeFontSize,
  contentFontSize,
  setCodeFontFamily,
  setCodeFontSize,
  setContentFontSize,
  setSyntaxTheme,
  setUiFontFamily,
  setUiFontSize,
  syntaxTheme,
  uiFontFamily,
  uiFontSize,
} from "../store/appearance_store";
import { sortProvidersForDisplay } from "./ProvidersSettingsSection";
import {
  buildSidebarFlatRows,
} from "./Sidebar";
import {
  filterAgentsForWorkspace,
  mapDiffOverrideToSubscribeInput,
} from "./WorkspaceScreen";
import type { DirectoryProjectView, DirectoryWorkspaceView } from "./directory_state";

test("SPC-01: filterAgentsForWorkspace strictly isolates sibling workspaces sharing cwd", () => {
  const agents = [
    { id: "ag-a", workspaceId: "ws-a", cwd: "/repo" },
    { id: "ag-b", workspaceId: "ws-b", cwd: "/repo" },
    { id: "ag-bg", workspaceId: "ws-b", cwd: "/repo", background: true },
    { id: "ag-int", workspaceId: "ws-b", cwd: "/repo", internal: true },
    { id: "ag-arch", workspaceId: "ws-b", cwd: "/repo", archivedAt: "2026-01-01T00:00:00Z" },
    { id: "ag-none", cwd: "/repo" },
  ];
  const filtered = filterAgentsForWorkspace(agents, "ws-b");
  expect(filtered.map((a) => a.id)).toEqual(["ag-b"]);
});

test("SPC-09: mapDiffOverrideToSubscribeInput maps all compare modes and range overrides", () => {
  expect(mapDiffOverrideToSubscribeInput("/repo", "ws-1", { mode: "working_tree" })).toEqual({
    cwd: "/repo",
    base: "HEAD",
    head: "WORKTREE",
    mergeBase: null,
    ignoreWhitespace: false,
    highlight: true,
    consumerId: "ws-1",
  });
  expect(mapDiffOverrideToSubscribeInput("/repo", "ws-1", { mode: "staged" })).toMatchObject({
    base: "HEAD",
    head: "INDEX",
  });
  expect(mapDiffOverrideToSubscribeInput("/repo", "ws-1", { mode: "unstaged" })).toMatchObject({
    base: "INDEX",
    head: "WORKTREE",
  });
  expect(
    mapDiffOverrideToSubscribeInput("/repo", "ws-1", {
      mode: "range",
      base: "main",
      head: "feature",
      mergeBase: "abc123",
      ignoreWhitespace: true,
    }),
  ).toEqual({
    cwd: "/repo",
    base: "main",
    head: "feature",
    mergeBase: "abc123",
    ignoreWhitespace: true,
    highlight: true,
    consumerId: "ws-1",
  });
});

test("STD-06 / SPC-08: review handoff refuses missing target and notifies draftStore subscribers", () => {
  const wsId = "ws-review-test";
  clearReviewDrafts(wsId);
  addReviewDraft(wsId, {
    id: "draft-1",
    filePath: "src/app.ts",
    side: "new",
    lineNumber: 10,
    body: "Please handle empty input.",
    createdAt: 0,
    updatedAt: 0,
  });

  // Missing target must return null instead of reporting false delivery success.
  const noTarget = packageReviewDraftsToComposer({ workspaceId: wsId });
  expect(noTarget).toBeNull();

  // With target agent ID, draftStore notifies subscribers immediately.
  const key = makeDraftKey(wsId, "ag-target");
  let notifiedCount = 0;
  let lastAttachmentCount = 0;
  const stop = draftStore.subscribe(key, (draft) => {
    notifiedCount += 1;
    lastAttachmentCount = draft.attachments.length;
  });
  const ok = packageReviewDraftsToComposer({ workspaceId: wsId, agentOrDraftId: "ag-target" });
  stop();
  expect(ok !== null).toBe(true);
  expect(notifiedCount).toBe(1);
  expect(lastAttachmentCount).toBe(1);
  clearReviewDrafts(wsId);
});

test("STD-11: buildSidebarFlatRows flattens 200+ workspaces and respects collapsed group IDs", () => {
  const projects: DirectoryProjectView[] = [
    { hostId: "h1", projectId: "p1", displayName: "Alpha", customName: null, rootPath: "/a" },
    { hostId: "h1", projectId: "p2", displayName: "Beta", customName: null, rootPath: "/b" },
  ];
  const workspaces: DirectoryWorkspaceView[] = [];
  for (let i = 0; i < 210; i++) {
    workspaces.push({
      hostId: "h1",
      hostLabel: "Local",
      workspaceId: `ws-${i}`,
      projectId: i % 2 === 0 ? "p1" : "p2",
      displayName: `WS ${i}`,
      title: `WS ${i}`,
      cwd: `/repo/${i}`,
      labels: [],
      pinned: false,
      fromCache: false,
      serviceHealth: "idle",
      updatedAt: "2026-01-01T00:00:00Z",
      lastUserMessageAt: null,
    });
  }

  const expanded = buildSidebarFlatRows(workspaces, projects, true, {}, "No project");
  expect(expanded.length).toBe(212); // 2 group headers + 210 workspaces

  const collapsedP1 = buildSidebarFlatRows(workspaces, projects, true, { p1: true }, "No project");
  expect(collapsedP1.length).toBe(107); // 2 headers + 105 p2 workspaces

  const flat = buildSidebarFlatRows(workspaces, projects, false, { p1: true }, "No project");
  expect(flat.length).toBe(210);
});

test("STD-08: WorkflowStore degrades cleanly when supportsWorkflows is false and keeps YAML validation", async () => {
  let remoteCalls = 0;
  const store = createWorkflowStore();
  store.attachClient({
    supportsWorkflows: false,
    validateWorkflowYaml: (yaml) => ({
      valid: yaml.trim().length > 0,
      errors: [],
      warnings: [],
      states: [],
      normalizedJson: "{}",
    }),
    listWorkflowDefinitions: async () => {
      remoteCalls += 1;
      return [];
    },
    listWorkflowRuns: async () => {
      remoteCalls += 1;
      return [];
    },
    inspectWorkflowRun: async () => {
      throw new Error("should not call");
    },
    triggerWorkflowRun: async () => {
      throw new Error("should not call");
    },
    cancelWorkflowRun: async () => {
      throw new Error("should not call");
    },
    resolveWorkflowGate: async () => {
      throw new Error("should not call");
    },
    onWorkflowRunUpdate: () => () => {},
  });
  await store.refresh();
  expect(remoteCalls).toBe(0);
  expect(store.error() ?? "").toContain("server_info.features.workflows");
  expect(store.setYamlDraft("name: test").valid).toBe(true);
  store.dispose();
});

test("UI-08: appearance font size, font family, and syntax theme signals update reactively", () => {
  const prevUi = uiFontSize();
  const prevContent = contentFontSize();
  const prevCode = codeFontSize();
  const prevUiFam = uiFontFamily();
  const prevCodeFam = codeFontFamily();
  const prevSyntax = syntaxTheme();
  setUiFontSize(16);
  setContentFontSize(17);
  setCodeFontSize(14);
  setUiFontFamily("Inter");
  setCodeFontFamily("JetBrains Mono");
  setSyntaxTheme("tokyo-night");
  expect(uiFontSize()).toBe(16);
  expect(contentFontSize()).toBe(17);
  expect(codeFontSize()).toBe(14);
  expect(uiFontFamily()).toBe("Inter");
  expect(codeFontFamily()).toBe("JetBrains Mono");
  expect(syntaxTheme()).toBe("tokyo-night");
  setUiFontSize(prevUi);
  setContentFontSize(prevContent);
  setCodeFontSize(prevCode);
  setUiFontFamily(prevUiFam);
  setCodeFontFamily(prevCodeFam);
  setSyntaxTheme(prevSyntax);
});

test("UI-09: sortProvidersForDisplay orders real providers canonically and places mock last", () => {
  const mk = (provider: string, available: boolean): AvailableProviderDto => ({
    provider,
    available,
    displayName: provider,
    hasInstallationHooks: false,
    supportsNativePaseoTools: false,
    requiresConfiguration: false,
    requiresOptIn: false,
    enabled: true,
    installed: available,
  });
  const sorted = sortProvidersForDisplay([
    mk("mock", true),
    mk("pi", true),
    mk("claude", false),
    mk("opencode", true),
    mk("codex", false),
    mk("zebra", false),
  ]);
  expect(sorted.map((p) => p.provider)).toEqual([
    "claude",
    "codex",
    "opencode",
    "pi",
    "zebra",
    "mock",
  ]);
});

test("UI-04 / UI-05 / UI-06 / UI-07 / UI-08: empty sidebar cards, focus hint, and appearance preview render", async () => {
  const app = await open("../../App.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    locale: "en-US",
  });
  await app.waitFor("id:sidebar-empty-add-project-card");
  expect(app.shows("id:sidebar-empty-import-session-card")).toBe(true);
  if (app.shows("Skip setup")) {
    await app.press("Skip setup");
  }
  await app.waitFor("id:sidebar-new-workspace-btn");
  await app.press("id:sidebar-new-workspace-btn");
  await app.waitFor("id:new-workspace-screen");
  expect(app.shows("id:composer-focus-hint")).toBe(false);

  await app.press("id:sidebar-settings-btn");
  await app.waitFor("id:settings-nav-appearance");
  await app.press("id:settings-nav-appearance");
  await app.waitFor("id:settings-ui-font-family");
  expect(app.shows("id:settings-code-font-family")).toBe(true);
  expect(app.shows("id:settings-syntax-theme-select")).toBe(true);
  expect(app.shows("id:settings-appearance-live-preview")).toBe(true);

  await app.press("id:settings-syntax-theme-select");
  await app.press("Tokyo Night");
  await app.waitUntil(() => app.texts("id:settings-appearance-live-preview").some((t) => t.includes("Tokyo Night")));

  const workspaceComposerApp = await open("./UiParityBugsFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    locale: "en-US",
    storage: { "lyrel.uiParityBugs.mode": "composer-enter" },
  });
  await workspaceComposerApp.waitFor("id:test-composer");
  await workspaceComposerApp.waitFor("id:composer-focus-hint");
  expect(workspaceComposerApp.shows("id:composer-focus-hint")).toBe(true);
});

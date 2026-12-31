import { expect, test } from "nsh/test";
import {
  computeImportEmptyState,
  filterSessionsByScope,
  isSameWorkspacePath,
  mergeRetriedProviderResult,
  nextImportPageLimit,
  parseRecentSessionsResponse,
  projectImportProviders,
  sortAndDedupeSessions,
} from "./ImportSessionSheet";

test("projectImportProviders filters disabled providers, deduplicates, and sorts alphabetically", () => {
  expect(
    projectImportProviders([
      { provider: "zeta", label: "Zeta", enabled: true },
      { provider: "alpha", label: "Alpha" },
      { provider: "disabled_one", label: "Disabled", enabled: false },
      { provider: "zeta", label: "Duplicate" },
      { provider: "", label: "Ignored" },
    ]),
  ).toEqual([
    { value: "alpha", title: "Alpha" },
    { value: "zeta", title: "Zeta" },
  ]);
});

test("parseRecentSessionsResponse supports both Paseo entries and Lyrel sessions with providerErrors", () => {
  const paseo = parseRecentSessionsResponse({
    payload: {
      entries: [
        {
          providerId: "omp",
          providerHandleId: "/tmp/omp/sess-1.jsonl",
          providerLabel: "Oh My Pi",
          title: "",
          firstPromptPreview: "Fix auth bug",
          lastPromptPreview: "Verify tests",
          cwd: "/repo/app",
          lastActivityAt: "2026-12-31T08:00:00Z",
        },
      ],
      filteredAlreadyImportedCount: 3,
      providerErrors: [{ provider: "kimi", message: "CLI timeout" }],
    },
  });
  expect(paseo.entries).toEqual([
    {
      sessionId: "/tmp/omp/sess-1.jsonl",
      provider: "omp",
      providerLabel: "Oh My Pi",
      title: "Fix auth bug",
      promptPreview: "Verify tests",
      cwd: "/repo/app",
      workspaceId: null,
      model: null,
      updatedAt: "2026-12-31T08:00:00Z",
    },
  ]);
  expect(paseo.filteredAlreadyImportedCount).toBe(3);
  expect(paseo.providerErrors).toEqual([{ provider: "kimi", message: "CLI timeout" }]);

  const legacy = parseRecentSessionsResponse({
    sessions: [
      {
        sessionId: "ag_legacy",
        provider: "pi",
        title: "Legacy pi session",
        cwd: "/repo/other",
        workspaceId: "ws_1",
        model: "kimi-k2",
        updatedAt: "2026-12-30T10:00:00Z",
      },
    ],
  });
  expect(legacy.entries.length).toBe(1);
  expect(legacy.entries[0]?.workspaceId).toBe("ws_1");
  expect(legacy.filteredAlreadyImportedCount).toBe(0);
});

test("filterSessionsByScope matches native cwd without workspaceId in workspace scope and unlocks all in global scope", () => {
  const entries = sortAndDedupeSessions([
    {
      sessionId: "s1",
      provider: "omp",
      title: "Native omp session",
      cwd: "/Users/dev/project/",
      workspaceId: null,
      updatedAt: "2026-12-31T08:02:00Z",
    },
    {
      sessionId: "s2",
      provider: "pi",
      title: "Other repo session",
      cwd: "/Users/dev/other",
      workspaceId: null,
      updatedAt: "2026-12-31T08:01:00Z",
    },
    {
      sessionId: "s3",
      provider: "kimi",
      title: "Workspace linked session",
      cwd: "/tmp/worktree-a",
      workspaceId: "ws_target",
      updatedAt: "2026-12-31T08:03:00Z",
    },
  ]);

  expect(isSameWorkspacePath("/Users/dev/project/", "/Users/dev/project")).toBe(true);
  expect(isSameWorkspacePath("C:\\Work\\Repo\\", "c:/work/repo")).toBe(true);

  const wsFiltered = filterSessionsByScope(entries, {
    scope: "workspace",
    targetWorkspaceId: "ws_target",
    defaultCwd: "/Users/dev/project",
    providerFilter: "all",
    query: "",
  });
  expect(wsFiltered.map((s) => s.sessionId)).toEqual(["s3", "s1"]);

  const globalFiltered = filterSessionsByScope(entries, {
    scope: "global",
    targetWorkspaceId: "ws_target",
    defaultCwd: "/Users/dev/project",
    providerFilter: "all",
    query: "",
  });
  expect(globalFiltered.map((s) => s.sessionId)).toEqual(["s3", "s1", "s2"]);

  const byProviderAndQuery = filterSessionsByScope(entries, {
    scope: "global",
    providerFilter: "omp",
    query: "native",
  });
  expect(byProviderAndQuery.map((s) => s.sessionId)).toEqual(["s1"]);
});

test("mergeRetriedProviderResult merges retried provider entries without clobbering other providers", () => {
  const merged = mergeRetriedProviderResult({
    existingSessions: [
      {
        sessionId: "p1",
        provider: "pi",
        title: "Pi session",
        cwd: "/repo",
        updatedAt: "2026-12-31T08:00:00Z",
      },
      {
        sessionId: "k_old",
        provider: "kimi",
        title: "Old kimi",
        cwd: "/repo",
        updatedAt: "2026-12-31T07:00:00Z",
      },
    ],
    existingErrors: [
      { provider: "kimi", label: "Kimi", message: "timeout" },
      { provider: "opencode", label: "OpenCode", message: "offline" },
    ],
    provider: "kimi",
    providerLabel: "Kimi",
    nextEntries: [
      {
        sessionId: "k_new",
        provider: "kimi",
        title: "Recovered kimi",
        cwd: "/repo",
        updatedAt: "2026-12-31T09:00:00Z",
      },
    ],
    nextError: null,
  });

  expect(merged.sessions.map((s) => `${s.provider}:${s.sessionId}`)).toEqual([
    "kimi:k_new",
    "pi:p1",
  ]);
  expect(merged.errors.map((e) => e.provider)).toEqual(["opencode"]);
});

test("pagination steps grow to protocol ceiling 200 and empty states distinguish reasons", () => {
  expect(nextImportPageLimit(15)).toBe(45);
  expect(nextImportPageLimit(45)).toBe(90);
  expect(nextImportPageLimit(90)).toBe(200);
  expect(nextImportPageLimit(200)).toBe(200);

  expect(
    computeImportEmptyState({
      query: "auth",
      providerFilter: "all",
      alreadyImportedCount: 0,
      allSourcesFailed: false,
    }),
  ).toContain("match");

  expect(
    computeImportEmptyState({
      query: "",
      providerFilter: "kimi",
      providerLabel: "Kimi",
      alreadyImportedCount: 0,
      allSourcesFailed: false,
    }),
  ).toContain("Kimi");

  expect(
    computeImportEmptyState({
      query: "",
      providerFilter: "all",
      alreadyImportedCount: 2,
      allSourcesFailed: false,
    }),
  ).toContain("already imported");
});

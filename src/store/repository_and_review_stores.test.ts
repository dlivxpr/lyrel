import { beforeEach, describe, expect, test } from "nsh/test";
import {
  addReviewAttachmentMirrorEntry,
  addReviewDraft,
  clearCodeReviewState,
  countReviewDraftsByFile,
  getActiveDiffCompareKey,
  getDiffCompareOverride,
  getDiffFocusTarget,
  getEditorJumpTarget,
  getExplorerTreeState,
  getReviewAttachmentMirror,
  getReviewDrafts,
  removeReviewAttachmentMirrorEntry,
  removeReviewDraft,
  resetCodeReviewStore,
  setActiveDiffScope,
  setDiffCompareOverride,
  setDiffFocusTarget,
  setEditorJumpTarget,
  setExplorerExpanded,
  setExplorerFilterQuery,
  setExplorerSelectedPath,
  setReviewAttachmentMirrorText,
  toggleExplorerExpanded,
  updateReviewDraft,
} from "./code_review_store";
import {
  clearEditorWorkspaceState,
  closeWorkspaceTab,
  getEditorDirtyPaths,
  getWorkspaceTabs,
  openWorkspaceTab,
  pinWorkspaceTab,
  resetEditorBuffersStore,
  setEditorDirty,
} from "./editor_buffers_store";
import {
  applyDiffStreamEvent,
  directoryKey,
  getChangeRequestState,
  getDirectoryListing,
  getFilePreview,
  getGitDiff,
  getGitStatus,
  resetRepositorySurfaceStore,
  setChangeRequestStatus,
  setChangeRequestTimeline,
  setDirectoryListing,
  setFilePreview,
  setGitStatus,
} from "./repository_surface_store";

describe("repository, code review, and editor buffer stores dual-keying isolation", () => {
  const SERVER = "srv_local_1";
  const CWD_WIN = "C:\\Work\\Lyrel\\";
  const CWD_NORM = "c:/Work/Lyrel";
  const WS_A = "ws_alpha";
  const WS_B = "ws_beta";

  beforeEach(() => {
    resetRepositorySurfaceStore();
    resetCodeReviewStore();
    resetEditorBuffersStore();
  });

  test("normalizes (serverId, cwd) identically across slash and drive-letter styles", () => {
    expect(directoryKey(SERVER, CWD_WIN)).toBe(directoryKey(SERVER, CWD_NORM));
    expect(directoryKey("srv_other", CWD_NORM)).not.toBe(
      directoryKey(SERVER, CWD_NORM),
    );
  });

  test("directory-backed surfaces stay synchronized across sibling workspaces sharing (serverId, cwd)", () => {
    setGitStatus(SERVER, CWD_WIN, { branch: "feat/s3", isDirty: true });
    expect(getGitStatus(SERVER, CWD_NORM)).toEqual({
      branch: "feat/s3",
      isDirty: true,
    });
    expect(getGitStatus("srv_other", CWD_NORM)).toBeNull();

    applyDiffStreamEvent({
      hostId: "host_1",
      serverId: SERVER,
      cwd: CWD_WIN,
      compareKey: "cmp_head",
      subscriptionId: "sub_1",
      snapshot: {
        slot: 1,
        revision: 4,
        baseRevision: 0,
        baseSha: "aaa",
        headSha: "bbb",
        mergeBaseSha: "aaa",
        entries: [
          {
            path: "README.md",
            oldPath: null,
            change: "modified",
            content: "text",
            additions: 2,
            deletions: 1,
            body: true,
          },
        ],
        files: [],
        diffTooLarge: false,
        omitted: [],
        errorCode: null,
        errorMessage: null,
      },
    });
    expect(getGitDiff(SERVER, CWD_NORM, "cmp_head")?.revision).toBe(4);
    expect(getGitDiff(SERVER, CWD_NORM, "cmp_head")?.headSha).toBe("bbb");

    setChangeRequestStatus(SERVER, CWD_WIN, { number: 42, abbrev: "PR", state: "open" });
    setChangeRequestTimeline(SERVER, CWD_NORM, 42, { items: [{ id: "ev_1" }] });
    const cr = getChangeRequestState(SERVER, CWD_WIN);
    expect(cr.status?.number).toBe(42);
    expect(cr.timelines["42"]).toEqual({ items: [{ id: "ev_1" }] });

    setFilePreview(SERVER, CWD_WIN, "src\\index.ts", {
      cwd: CWD_NORM,
      path: "src/index.ts",
      content: "export const ok = true;",
      contentEncoding: "utf-8",
      isBinary: false,
      mimeType: "text/typescript",
      revision: "rev_1",
      modifiedAt: "2026-12-27T00:00:00Z",
      size: 23,
    });
    expect(getFilePreview(SERVER, CWD_NORM, "src/index.ts")?.revision).toBe("rev_1");

    setDirectoryListing(SERVER, CWD_WIN, "", {
      cwd: CWD_NORM,
      path: "",
      entries: [
        {
          name: "README.md",
          path: "README.md",
          kind: "file",
          size: 16,
          modifiedAt: "2026-12-27T00:00:00Z",
        },
      ],
      updatedAt: 100,
    });
    expect(getDirectoryListing(SERVER, CWD_NORM, "")?.entries.length).toBe(1);
  });

  test("workspace-owned states never leak between two workspaces sharing the same (serverId, cwd)", () => {
    setGitStatus(SERVER, CWD_NORM, { branch: "feat/s3", isDirty: true });

    addReviewDraft(WS_A, {
      id: "d1",
      filePath: "src/app.ts",
      side: "new",
      lineNumber: 12,
      body: "Use strict check",
      createdAt: 1,
      updatedAt: 1,
    });
    updateReviewDraft(WS_A, "d1", "Use strict null check", 2);
    expect(getReviewDrafts(WS_A).length).toBe(1);
    expect(getReviewDrafts(WS_A)[0].body).toBe("Use strict null check");
    expect(countReviewDraftsByFile(WS_A)).toEqual({ "src/app.ts": 1 });
    expect(getReviewDrafts(WS_B).length).toBe(0);
    removeReviewDraft(WS_A, "d1");
    expect(getReviewDrafts(WS_A).length).toBe(0);

    setDiffCompareOverride(WS_A, { mode: "staged", ignoreWhitespace: true });
    expect(getDiffCompareOverride(WS_A)?.mode).toBe("staged");
    expect(getDiffCompareOverride(WS_B)).toBeNull();

    setReviewAttachmentMirrorText(WS_A, "Fix review comments");
    addReviewAttachmentMirrorEntry(WS_A, {
      id: "att_1",
      kind: "review_draft",
      label: "1 comment",
      payload: { count: 1 },
    });
    expect(getReviewAttachmentMirror(WS_A).text).toBe("Fix review comments");
    expect(getReviewAttachmentMirror(WS_A).attachments.length).toBe(1);
    expect(getReviewAttachmentMirror(WS_B).text).toBe("");
    expect(getReviewAttachmentMirror(WS_B).attachments.length).toBe(0);
    removeReviewAttachmentMirrorEntry(WS_A, "att_1");
    expect(getReviewAttachmentMirror(WS_A).attachments.length).toBe(0);

    setExplorerExpanded(WS_A, "src", true);
    toggleExplorerExpanded(WS_A, "src/ui");
    setExplorerSelectedPath(WS_A, "src/ui/button.tsx");
    setExplorerFilterQuery(WS_A, "button");
    expect(getExplorerTreeState(WS_A).expandedPaths).toEqual(["src", "src/ui"]);
    expect(getExplorerTreeState(WS_A).selectedPath).toBe("src/ui/button.tsx");
    expect(getExplorerTreeState(WS_B)).toEqual({
      expandedPaths: [],
      selectedPath: null,
      filterQuery: "",
      sortMode: "name",
      showHidden: false,
    });

    openWorkspaceTab(WS_A, {
      id: "file:README.md",
      kind: "file",
      title: "README.md",
      path: "README.md",
      pinned: false,
    });
    openWorkspaceTab(WS_A, {
      id: "file:CHANGELOG.md",
      kind: "file",
      title: "CHANGELOG.md",
      path: "CHANGELOG.md",
      pinned: false,
    });
    // Non-pinned preview tab replaces the previous preview tab.
    expect(getWorkspaceTabs(WS_A).length).toBe(1);
    expect(getWorkspaceTabs(WS_A)[0].id).toBe("file:CHANGELOG.md");
    pinWorkspaceTab(WS_A, "file:CHANGELOG.md");
    openWorkspaceTab(WS_A, {
      id: "diff:main",
      kind: "diff",
      title: "Diff",
      pinned: false,
    });
    expect(getWorkspaceTabs(WS_A).length).toBe(2);
    expect(getWorkspaceTabs(WS_A).find((t) => t.id === "file:CHANGELOG.md")?.pinned).toBe(
      true,
    );
    expect(getWorkspaceTabs(WS_B).length).toBe(0);
    closeWorkspaceTab(WS_A, "diff:main");
    expect(getWorkspaceTabs(WS_A).length).toBe(1);

    clearCodeReviewState(WS_A);
    clearEditorWorkspaceState(WS_A);
    expect(getExplorerTreeState(WS_A).expandedPaths).toEqual([]);
    expect(getWorkspaceTabs(WS_A).length).toBe(0);
    // Directory-backed truth MUST survive workspace-owned state cleanup.
    expect(getGitStatus(SERVER, CWD_NORM)?.branch).toBe("feat/s3");
  });

  test("isolates DiffFocusTarget, diff scopes, EditorJumpTarget, and dirty paths per workspace", () => {
    expect(getActiveDiffCompareKey(WS_A)).toBe("default");
    setActiveDiffScope(WS_A, "uncommitted");
    expect(getActiveDiffCompareKey(WS_A)).toBe("unstaged");
    expect(getActiveDiffCompareKey(WS_B)).toBe("default");
    setActiveDiffScope(WS_A, "committed");
    expect(getActiveDiffCompareKey(WS_A)).toBe("staged");
    setActiveDiffScope(WS_A, "all");
    expect(getActiveDiffCompareKey(WS_A)).toBe("default");

    setDiffFocusTarget(WS_A, {
      path: "./src\\App.tsx",
      section: "unstaged",
      hunkId: "hunk_1",
      line: 42,
      nonce: 1,
    });
    expect(getDiffFocusTarget(WS_A)).toEqual({
      path: "src/App.tsx",
      section: "unstaged",
      hunkId: "hunk_1",
      line: 42,
      nonce: 1,
    });
    expect(getDiffFocusTarget(WS_B)).toBe(null);

    setEditorJumpTarget(WS_A, {
      path: "src\\store\\code_workflow_store.ts",
      line: 10,
      column: 4,
      preview: true,
      nonce: 2,
    });
    expect(getEditorJumpTarget(WS_A)).toEqual({
      path: "src/store/code_workflow_store.ts",
      line: 10,
      column: 4,
      preview: true,
      nonce: 2,
    });
    expect(getEditorJumpTarget(WS_B)).toBe(null);

    setEditorDirty(WS_A, "src\\b.ts", true);
    setEditorDirty(WS_A, "./src/a.ts", true);
    setEditorDirty(WS_A, "src/a.ts", true);
    expect(getEditorDirtyPaths(WS_A)).toEqual(["src/a.ts", "src/b.ts"]);
    expect(getEditorDirtyPaths(WS_B)).toEqual([]);
    setEditorDirty(WS_A, "src/a.ts", false);
    expect(getEditorDirtyPaths(WS_A)).toEqual(["src/b.ts"]);

    clearCodeReviewState(WS_A);
    clearEditorWorkspaceState(WS_A);
    expect(getDiffFocusTarget(WS_A)).toBe(null);
    expect(getEditorJumpTarget(WS_A)).toBe(null);
    expect(getEditorDirtyPaths(WS_A)).toEqual([]);
    expect(getActiveDiffCompareKey(WS_A)).toBe("default");
  });
});

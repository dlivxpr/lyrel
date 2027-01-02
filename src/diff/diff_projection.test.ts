import { beforeEach, describe, expect, test } from "nsh/test";
import type { DiffSnapshotDto } from "lyrel-native";
import { toDaemonAttachments } from "../composer/attachments";
import { draftStore, makeDraftKey } from "../composer/draft_store";
import {
  addReviewAttachmentMirrorEntry,
  addReviewDraft,
  getReviewAttachmentMirror,
  getReviewDrafts,
  resetCodeReviewStore,
} from "../store/code_review_store";
import {
  classifyDiffEntry,
  computeSnapshotTotals,
  detectLanguageFromPath,
  diffFileBodyToDecorations,
  diffFileBodyToUnifiedPatch,
  diffSnapshotToUnifiedPatch,
  toggleDiffToolbar,
  type DiffToolbarState,
} from "./diff_projection";
import {
  buildReviewDraftAttachment,
  ensureReviewAnnotationExtension,
  formatDiffSelectionSnippet,
  formatFileDiffHandoff,
  formatReviewDraftsMarkdown,
  packageDiffSnippetToComposer,
  packageReviewDraftsToComposer,
  resolveReviewComposerTarget,
} from "./review_handoff";
import { normalizeDiffPath } from "./diff_projection";

function sampleSnapshot(): DiffSnapshotDto {
  return {
    slot: 3,
    revision: 7,
    baseRevision: 0,
    baseSha: "aaa111",
    headSha: "bbb222",
    mergeBaseSha: "ccc333",
    entries: [
      {
        path: "src/app.ts",
        oldPath: null,
        change: "modified",
        content: "text",
        additions: 2,
        deletions: 1,
        body: true,
      },
      {
        path: "src/new_name.ts",
        oldPath: "src/old_name.ts",
        change: "renamed",
        content: "text",
        additions: 1,
        deletions: 1,
        body: true,
      },
      {
        path: "assets/logo.png",
        oldPath: null,
        change: "added",
        content: "binary",
        additions: 0,
        deletions: 0,
        body: false,
      },
      {
        path: "dist/bundle.js",
        oldPath: null,
        change: "modified",
        content: "text",
        additions: 4000,
        deletions: 1200,
        body: false,
      },
      {
        path: "generated/schema.json",
        oldPath: null,
        change: "modified",
        content: "text",
        additions: 900,
        deletions: 100,
        body: false,
      },
    ],
    files: [
      {
        path: "src/app.ts",
        hunks: [
          {
            oldStart: 1,
            oldCount: 2,
            newStart: 1,
            newCount: 3,
            lines: [
              { kind: "context", content: "const x = 1;", runs: [] },
              {
                kind: "remove",
                content: 'const msg = "old";',
                runs: [
                  { style: "keyword", styleCode: 1, length: 5 },
                  { style: "none", styleCode: 0, length: 7 },
                  { style: "string", styleCode: 3, length: 5 },
                ],
              },
              {
                kind: "add",
                content: '🚀 const msg = "new";',
                runs: [
                  { style: "string", styleCode: 3, length: 2 },
                  { style: "none", styleCode: 0, length: 1 },
                  { style: "keyword", styleCode: 1, length: 5 },
                  { style: "none", styleCode: 0, length: 7 },
                  { style: "string", styleCode: 3, length: 5 },
                ],
              },
              { kind: "add", content: "export { msg };", runs: [] },
            ],
          },
        ],
      },
      {
        path: "src/new_name.ts",
        hunks: [
          {
            oldStart: 5,
            oldCount: 1,
            newStart: 5,
            newCount: 1,
            lines: [
              { kind: "remove", content: "export const a = 1;", runs: [] },
              { kind: "add", content: "export const a = 2;", runs: [] },
            ],
          },
        ],
      },
    ],
    diffTooLarge: true,
    omitted: ["dist/bundle.js"],
    errorCode: null,
    errorMessage: null,
  };
}

describe("diff_projection", () => {
  test("converts DiffFileBodyDto and DiffSnapshotDto into valid unified patch text", () => {
    const snap = sampleSnapshot();
    const single = diffFileBodyToUnifiedPatch(snap.entries[0], snap.files[0]);
    expect(single).toContain("diff --git a/src/app.ts b/src/app.ts");
    expect(single).toContain("--- a/src/app.ts");
    expect(single).toContain("+++ b/src/app.ts");
    expect(single).toContain("@@ -1,2 +1,3 @@");
    expect(single).toContain(" const x = 1;");
    expect(single).toContain('-const msg = "old";');
    expect(single).toContain('+🚀 const msg = "new";');
    expect(single).toContain("+export { msg };");

    const renamed = diffFileBodyToUnifiedPatch(snap.entries[1], snap.files[1]);
    expect(renamed).toContain("diff --git a/src/old_name.ts b/src/new_name.ts");
    expect(renamed).toContain("rename from src/old_name.ts");
    expect(renamed).toContain("rename to src/new_name.ts");

    const combined = diffSnapshotToUnifiedPatch(snap);
    expect(combined).toContain("src/app.ts");
    expect(combined).toContain("src/new_name.ts");
    expect(combined).not.toContain("assets/logo.png");
    expect(combined).not.toContain("dist/bundle.js");
  });

  test("handles added and deleted file headers correctly", () => {
    const added = diffFileBodyToUnifiedPatch(
      {
        path: "src/added.rs",
        oldPath: null,
        change: "added",
        content: "text",
        additions: 1,
        deletions: 0,
        body: true,
      },
      {
        path: "src/added.rs",
        hunks: [
          {
            oldStart: 0,
            oldCount: 0,
            newStart: 1,
            newCount: 1,
            lines: [{ kind: "add", content: "fn main() {}", runs: [] }],
          },
        ],
      },
    );
    expect(added).toContain("new file mode 100644");
    expect(added).toContain("--- /dev/null");
    expect(added).toContain("+++ b/src/added.rs");

    const deleted = diffFileBodyToUnifiedPatch(
      {
        path: "src/gone.ts",
        oldPath: null,
        change: "deleted",
        content: "text",
        additions: 0,
        deletions: 1,
        body: true,
      },
      {
        path: "src/gone.ts",
        hunks: [
          {
            oldStart: 1,
            oldCount: 1,
            newStart: 0,
            newCount: 0,
            lines: [{ kind: "remove", content: "bye();", runs: [] }],
          },
        ],
      },
    );
    expect(deleted).toContain("deleted file mode 100644");
    expect(deleted).toContain("--- a/src/gone.ts");
    expect(deleted).toContain("+++ /dev/null");
  });

  test("maps UTF-16 DiffHighlightRunDto offsets accurately onto DiffDecoration ranges", () => {
    const snap = sampleSnapshot();
    const decorations = diffFileBodyToDecorations("src/app.ts", snap.files[0]);
    // Remove line 1 (0-based): keyword (0..5), string (12..17)
    const oldKw = decorations.find(
      (d) => d.side === "old" && d.token === "keyword",
    );
    expect(oldKw?.range).toEqual({
      start: { line: 1, column: 0 },
      end: { line: 1, column: 5 },
    });
    const oldStr = decorations.find(
      (d) => d.side === "old" && d.token === "string",
    );
    expect(oldStr?.range).toEqual({
      start: { line: 1, column: 12 },
      end: { line: 1, column: 17 },
    });

    // Add line 1 (0-based): `🚀` is 2 UTF-16 code units, space is 1, `const` is 3..8.
    const newKw = decorations.find(
      (d) => d.side === "new" && d.token === "keyword",
    );
    expect(newKw?.range).toEqual({
      start: { line: 1, column: 3 },
      end: { line: 1, column: 8 },
    });
    expect(newKw?.path).toBe("src/app.ts");
  });

  test("classifies binary, omitted, diffTooLarge, and renderable entries", () => {
    const snap = sampleSnapshot();
    expect(classifyDiffEntry(snap, snap.entries[0])).toBe("renderable");
    expect(classifyDiffEntry(snap, snap.entries[1])).toBe("renderable");
    expect(classifyDiffEntry(snap, snap.entries[2])).toBe("binary");
    expect(classifyDiffEntry(snap, snap.entries[3])).toBe("omitted");
    expect(classifyDiffEntry(snap, snap.entries[4])).toBe("too_large");

    const totals = computeSnapshotTotals(snap);
    expect(totals.added).toBe(4903);
    expect(totals.deleted).toBe(1302);
    expect(totals.files).toBe(5);
    expect(totals.binaryCount).toBe(1);
    expect(totals.omittedCount).toBe(1);
    expect(totals.tooLargeCount).toBe(1);
  });

  test("detects language identifier from repo-relative and Windows file paths", () => {
    expect(detectLanguageFromPath("src/app.tsx")).toBe("tsx");
    expect(detectLanguageFromPath("crates/daemon/src/lib.rs")).toBe("rust");
    expect(detectLanguageFromPath("README.md")).toBe("markdown");
    expect(detectLanguageFromPath("Makefile")).toBeNull();
    expect(detectLanguageFromPath(String.raw`\\?\C:\repo.v1\src\App.TSX`)).toBe("tsx");
    expect(detectLanguageFromPath(String.raw`.\crates\lyrel-daemon\src\diff_service.rs`)).toBe("rust");
    expect(normalizeDiffPath(String.raw`\\?\src\components\Panel.tsx`)).toBe("src/components/Panel.tsx");
    expect(normalizeDiffPath(String.raw`.\src\a.ts`)).toBe("src/a.ts");
  });
});

describe("review_handoff", () => {
  beforeEach(() => {
    resetCodeReviewStore();
    draftStore.reset();
    ensureReviewAnnotationExtension();
  });

  test("formats grouped Markdown sorted by file, line, and side", () => {
    const md = formatReviewDraftsMarkdown([
      {
        id: "d2",
        filePath: "src/b.ts",
        side: "new",
        lineNumber: 20,
        body: "Handle empty input",
        createdAt: 2,
        updatedAt: 2,
      },
      {
        id: "d1",
        filePath: "src/a.ts",
        side: "old",
        lineNumber: 5,
        body: "Keep fallback comment",
        createdAt: 1,
        updatedAt: 1,
      },
      {
        id: "d3",
        filePath: "src/a.ts",
        side: "new",
        lineNumber: 2,
        body: "Use strict equality",
        createdAt: 3,
        updatedAt: 3,
      },
    ]);
    expect(md).toContain("3 review comments across 2 files");
    const idxA = md.indexOf("### `src/a.ts`");
    const idxB = md.indexOf("### `src/b.ts`");
    expect(idxA).toBeGreaterThan(-1);
    expect(idxB).toBeGreaterThan(idxA);
    expect(md.indexOf("new L2")).toBeLessThan(md.indexOf("old L5"));
  });

  test("packages drafts strictly per workspaceId into code_workflow_store and draftStore without sibling leakage", () => {
    addReviewDraft("ws_alpha", {
      id: "d_alpha_1",
      filePath: "src/app.ts",
      side: "new",
      lineNumber: 12,
      body: "Return typed error code",
      createdAt: 10,
      updatedAt: 10,
    });
    // Pre-existing unrelated attachment in ws_alpha must remain intact.
    addReviewAttachmentMirrorEntry("ws_alpha", {
      id: "file_keep_1",
      kind: "file",
      label: "spec.md",
      payload: {},
    });

    const packed = packageReviewDraftsToComposer({
      workspaceId: "ws_alpha",
      agentOrDraftId: "agent_alpha",
    });
    expect(packed).not.toBeNull();
    expect(packed!.commentCount).toBe(1);
    expect(packed!.fileCount).toBe(1);
    expect(packed!.attachment.kind).toBe("review_annotation");

    // code_workflow_store isolation
    const alphaWsDraft = getReviewAttachmentMirror("ws_alpha");
    expect(alphaWsDraft.attachments.length).toBe(2);
    expect(alphaWsDraft.attachments.some((a) => a.kind === "review_annotation")).toBe(true);
    expect(getReviewAttachmentMirror("ws_beta").attachments.length).toBe(0);
    expect(getReviewDrafts("ws_beta").length).toBe(0);

    // RichComposer draftStore isolation + daemon serialization via extension registry
    const keyAlpha = makeDraftKey("ws_alpha", "agent_alpha");
    const keyBeta = makeDraftKey("ws_beta", "agent_beta");
    expect(draftStore.getDraft(keyAlpha).attachments.length).toBe(1);
    expect(draftStore.getDraft(keyBeta).attachments.length).toBe(0);

    const daemonPayload = toDaemonAttachments(draftStore.getDraft(keyAlpha).attachments);
    expect(daemonPayload.length).toBe(1);
    expect(daemonPayload[0].type).toBe("review_annotation");
    expect(daemonPayload[0].commentCount).toBe(1);
    expect(String(daemonPayload[0].markdown)).toContain("Return typed error code");

    // Packaging again after editing replaces the old review bundle instead of duplicating it.
    addReviewDraft("ws_alpha", {
      id: "d_alpha_2",
      filePath: "src/app.ts",
      side: "new",
      lineNumber: 18,
      body: "Add unit test",
      createdAt: 20,
      updatedAt: 20,
    });
    const packed2 = packageReviewDraftsToComposer({
      workspaceId: "ws_alpha",
      agentOrDraftId: "agent_alpha",
    });
    expect(packed2!.commentCount).toBe(2);
    expect(
      getReviewAttachmentMirror("ws_alpha").attachments.filter((a) => a.kind === "review_annotation")
        .length,
    ).toBe(1);
    expect(draftStore.getDraft(keyAlpha).attachments.length).toBe(1);

    // Empty workspace returns null cleanly.
    expect(
      packageReviewDraftsToComposer({
        workspaceId: "ws_beta",
        agentOrDraftId: "agent_beta",
      }),
    ).toBeNull();
    expect(buildReviewDraftAttachment("ws_alpha", [])).toBeNull();
  });

  test("formats diff selection snippets and whole-file diffs and hands off to draft composer target when agentId is absent", () => {
    expect(resolveReviewComposerTarget(undefined, undefined)).toBe("draft");
    expect(resolveReviewComposerTarget("", "draft:9")).toBe("draft:9");
    expect(resolveReviewComposerTarget("agent_1", "draft:9")).toBe("agent_1");

    const snippetMd = formatDiffSelectionSnippet({
      filePath: String.raw`\\?\src\app.ts`,
      side: "new",
      startLine: 10,
      endLine: 12,
      text: "const x = ```fence```;\nreturn x;",
    });
    expect(snippetMd).toContain("### `src/app.ts` (new L10-12)");
    expect(snippetMd).toContain("````typescript");
    expect(snippetMd).toContain("return x;");

    const fileDiffMd = formatFileDiffHandoff({
      filePath: String.raw`src\app.ts`,
      patch: "@@ -1,1 +1,2 @@\n+const y = 2;",
      change: "modified",
      additions: 1,
      deletions: 0,
    });
    expect(fileDiffMd).toContain("### Diff: `src/app.ts` (modified, +1 / -0)");
    expect(fileDiffMd).toContain("```diff");
    expect(fileDiffMd).toContain("+const y = 2;");

    const handoff = packageDiffSnippetToComposer({
      workspaceId: "ws_draft_only",
      agentOrDraftId: undefined,
      kind: "diff_selection",
      filePath: "src/app.ts",
      side: "new",
      startLine: 10,
      endLine: 12,
      markdown: snippetMd,
    });
    expect(handoff.targetId).toBe("draft");
    expect(handoff.isDraftTarget).toBe(true);
    expect(handoff.attachment.kind).toBe("text_snippet");

    const draftKey = makeDraftKey("ws_draft_only", "draft");
    const draftAtts = draftStore.getDraft(draftKey).attachments;
    expect(draftAtts.length).toBe(1);
    expect(draftAtts[0].label).toBe("src/app.ts:L10-12");

    const daemonAtts = toDaemonAttachments(draftAtts);
    expect(daemonAtts[0].type).toBe("text_snippet");
    expect(String(daemonAtts[0].text)).toContain("### `src/app.ts` (new L10-12)");
    expect(getReviewAttachmentMirror("ws_draft_only").attachments.length).toBe(1);
    expect(getReviewAttachmentMirror("ws_other").attachments.length).toBe(0);
  });
});

test("Diff toolbar projection toggles one native option immutably", () => {
  const state: DiffToolbarState = { ignoreWhitespace: false, softWrap: false, expandAll: false };
  expect(toggleDiffToolbar(state, "ignoreWhitespace")).toEqual({
    ignoreWhitespace: true,
    softWrap: false,
    expandAll: false,
  });
  expect(state.ignoreWhitespace).toBe(false);
});

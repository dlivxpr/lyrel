import { expect, test } from "nsh/test";
import {
  applyLineSeparator,
  buildImageDataUri,
  buildMergeConflictAttachment,
  detectEditorLanguage,
  detectLineSeparator,
  detectPreviewRoute,
  findMergeConflicts,
  formatByteSize,
  isPlatformUnavailableError,
  isStaleWriteConflictError,
  joinAbsPath,
} from "./file_routing";
import {
  getEditorJumpTarget,
  resetCodeReviewStore,
  setEditorJumpTarget,
} from "../store/code_review_store";
import {
  getEditorDirtyPaths,
  resetEditorBuffersStore,
  setEditorDirty,
} from "../store/editor_buffers_store";
import {
  parseBranchSuggestions,
  parseCheckoutCommitResult,
  parseCheckoutStatus,
  parseStashList,
} from "./git_utils";

test("detectPreviewRoute routes markdown, images, text, and binary/pdf accurately", () => {
  expect(detectPreviewRoute("README.md", "text/markdown")).toBe("markdown");
  expect(detectPreviewRoute("docs/guide.MARKDOWN", "text/plain")).toBe("markdown");
  expect(detectPreviewRoute("assets/logo.png", "image/png")).toBe("image");
  expect(detectPreviewRoute("photo.jpeg", "application/octet-stream")).toBe("image");
  expect(detectPreviewRoute("icon.svg", "image/svg+xml")).toBe("image");
  expect(detectPreviewRoute("spec.pdf", "application/pdf")).toBe("binary");
  expect(detectPreviewRoute("archive.zip", "application/zip")).toBe("binary");
  expect(detectPreviewRoute("unknown.bin", "application/octet-stream")).toBe("binary");
  expect(detectPreviewRoute("src/main.ts", "text/typescript")).toBe("text");
  expect(detectPreviewRoute("src/lib.rs", "application/octet-stream")).toBe("text");
  expect(detectPreviewRoute("Dockerfile", "text/plain")).toBe("text");
});

test("detectPreviewRoute treats explicit isBinary flag as binary unless image", () => {
  expect(detectPreviewRoute("notes.txt", "application/octet-stream", true)).toBe("binary");
  expect(detectPreviewRoute("banner.webp", "image/webp", true)).toBe("image");
  expect(detectPreviewRoute("report.pdf", "application/pdf", true)).toBe("binary");
});

test("detectEditorLanguage maps extensions and filenames for syntax highlighting", () => {
  expect(detectEditorLanguage("src/app.tsx")).toBe("tsx");
  expect(detectEditorLanguage("src/main.rs")).toBe("rust");
  expect(detectEditorLanguage("Cargo.toml")).toBe("toml");
  expect(detectEditorLanguage("README.md")).toBe("markdown");
  expect(detectEditorLanguage("styles/app.css")).toBe("css");
  expect(detectEditorLanguage("script.py")).toBe("python");
  expect(detectEditorLanguage("config.yml")).toBe("yaml");
  expect(detectEditorLanguage("Makefile")).toBe("makefile");
  expect(detectEditorLanguage("notes.unknownext")).toBeNull();
});

test("findMergeConflicts parses Git merge conflict markers with 0-based line indices", () => {
  const text = [
    "line 0",
    "<<<<<<< HEAD",
    "const x = 'ours';",
    "=======",
    "const x = 'theirs';",
    ">>>>>>> feature/alt",
    "line 6",
    "<<<<<<< HEAD",
    "a = 1",
    "||||||| base",
    "a = 0",
    "=======",
    "a = 2",
    ">>>>>>> other",
  ].join("\n");

  const blocks = findMergeConflicts(text);
  expect(blocks.length).toBe(2);
  expect(blocks[0]).toEqual({
    index: 0,
    startLine: 1,
    separatorLine: 3,
    endLine: 5,
    oursLabel: "HEAD",
    theirsLabel: "feature/alt",
    ours: "const x = 'ours';",
    theirs: "const x = 'theirs';",
  });
  expect(blocks[1].startLine).toBe(7);
  expect(blocks[1].separatorLine).toBe(11);
  expect(blocks[1].endLine).toBe(13);
  expect(blocks[1].oursLabel).toBe("HEAD");
  expect(blocks[1].theirsLabel).toBe("other");
  expect(blocks[1].theirs).toBe("a = 2");
});

test("buildMergeConflictAttachment creates structured Composer attachment payload", () => {
  const att = buildMergeConflictAttachment("src/conflict.ts", [
    {
      index: 0,
      startLine: 2,
      separatorLine: 4,
      endLine: 6,
      oursLabel: "HEAD",
      theirsLabel: "topic",
      ours: "alpha",
      theirs: "beta",
    },
  ]);
  expect(att.kind).toBe("git_merge_conflict");
  expect(att.label).toContain("src/conflict.ts");
  expect(att.label).toContain("1");
  const payload = att.payload as { filePath: string; conflictCount: number; blocks: unknown[] };
  expect(payload.filePath).toBe("src/conflict.ts");
  expect(payload.conflictCount).toBe(1);
  expect(payload.blocks.length).toBe(1);
});

test("buildImageDataUri, formatByteSize, joinAbsPath, and error code matchers work cross-platform", () => {
  expect(buildImageDataUri("image/png", "YWJj")).toBe("data:image/png;base64,YWJj");
  expect(buildImageDataUri("image/svg+xml", null)).toBeNull();
  expect(formatByteSize(512)).toBe("512 B");
  expect(formatByteSize(2048)).toBe("2.0 KB");
  expect(formatByteSize(3 * 1024 * 1024)).toBe("3.0 MB");
  expect(joinAbsPath("C:\\repo\\", "src/app.ts")).toBe("C:\\repo\\src\\app.ts");
  expect(joinAbsPath("/tmp/repo/", "docs/spec.pdf")).toBe("/tmp/repo/docs/spec.pdf");
  expect(isPlatformUnavailableError("ERR_FEATURE_UNAVAILABLE_ON_PLATFORM: desktop only")).toBe(true);
  expect(isPlatformUnavailableError("other_error")).toBe(false);
  expect(isStaleWriteConflictError("stale_write_conflict: expected rev x")).toBe(true);
  expect(isStaleWriteConflictError("permission_denied")).toBe(false);
});

test("git_utils parsers handle wrapped daemon responses safely", () => {
  const status = parseCheckoutStatus({
    payload: {
      status: {
        isGit: true,
        branch: "main",
        headSha: "abc1234",
        isDirty: true,
        aheadOfOrigin: 2,
        behindOfOrigin: 1,
        hasConflicts: true,
        conflictFiles: ["a.txt"],
        staged: ["b.txt"],
        unstaged: ["a.txt"],
        untracked: ["c.txt"],
        upstream: "origin/main",
      },
    },
  });
  expect(status.branch).toBe("main");
  expect(status.isDirty).toBe(true);
  expect(status.aheadOfOrigin).toBe(2);
  expect(status.behindOfOrigin).toBe(1);
  expect(status.hasConflicts).toBe(true);
  expect(status.conflictFiles).toEqual(["a.txt"]);
  expect(status.staged).toEqual(["b.txt"]);
  expect(status.unstaged).toEqual(["a.txt"]);
  expect(status.untracked).toEqual(["c.txt"]);

  const branches = parseBranchSuggestions({
    branches: ["main", "feature/a"],
    currentBranch: "main",
    defaultBranch: "main",
  });
  expect(branches.branches).toEqual(["main", "feature/a"]);

  const stashes = parseStashList({
    payload: {
      stashes: [{ ref: "stash@{0}", index: 0, sha: "deadbeef", timestamp: 1700000000, message: "wip" }],
    },
  });
  expect(stashes.length).toBe(1);
  expect(stashes[0].ref).toBe("stash@{0}");
  expect(stashes[0].message).toBe("wip");

  const commit = parseCheckoutCommitResult({
    payload: {
      ok: true,
      commitSha: "1234567",
      message: "chore: update notes.txt",
      generatedMessage: true,
    },
  });
  expect(commit.commitSha).toBe("1234567");
  expect(commit.generatedMessage).toBe(true);
  expect(commit.message).toBe("chore: update notes.txt");
});

test("detectLineSeparator and applyLineSeparator preserve CRLF and LF line endings", () => {
  expect(detectLineSeparator("a\r\nb\r\n")).toBe("\r\n");
  expect(detectLineSeparator("a\nb\n")).toBe("\n");
  expect(detectLineSeparator("single line")).toBe("\n");

  expect(applyLineSeparator("line1\nline2\n", "\r\n")).toBe("line1\r\nline2\r\n");
  expect(applyLineSeparator("line1\r\nline2\n", "\r\n")).toBe("line1\r\nline2\r\n");
  expect(applyLineSeparator("line1\r\nline2\r\n", "\n")).toBe("line1\nline2\n");
});

test("EditorJumpTarget and setEditorDirty store contracts normalize Windows paths", () => {
  resetCodeReviewStore();
resetEditorBuffersStore();
  setEditorJumpTarget("ws_1", {
    path: ".\\src\\editor\\EditorPanel.tsx",
    line: 42,
    column: 7,
    preview: true,
    nonce: 1,
  });
  expect(getEditorJumpTarget("ws_1")).toEqual({
    path: "src/editor/EditorPanel.tsx",
    line: 42,
    column: 7,
    preview: true,
    nonce: 1,
  });

  setEditorDirty("ws_1", "src\\editor\\EditorPanel.tsx", true);
  expect(getEditorDirtyPaths("ws_1")).toEqual(["src/editor/EditorPanel.tsx"]);
  setEditorDirty("ws_1", "src/editor/EditorPanel.tsx", false);
  expect(getEditorDirtyPaths("ws_1")).toEqual([]);
  resetCodeReviewStore();
resetEditorBuffersStore();
});

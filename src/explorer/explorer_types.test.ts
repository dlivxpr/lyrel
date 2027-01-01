import { expect, test } from "nsh/test";
import {
  buildChangesTreeGroups,
  buildChangesTreeItems,
  buildExplorerDiffTab,
  buildExplorerFileTab,
  buildFileTreeItems,
  computeUploadChunkCount,
  EXPLORER_UPLOAD_CHUNK_BYTES,
  joinRelPath,
  parentRelPath,
  parseCheckoutStatus,
  validateEntryName,
  validateUploadFileName,
} from "./explorer_types";

test("buildFileTreeItems sorts folders before files and filters while preserving matching ancestor folders", () => {
  const listings = {
    "": [
      { name: "README.md", path: "README.md", kind: "file", size: 20, modifiedAt: "2026-01-01T00:00:00Z" },
      { name: "src", path: "src", kind: "directory", size: 0, modifiedAt: "2026-01-01T00:00:00Z" },
    ],
    src: [
      { name: "alpha.ts", path: "src/alpha.ts", kind: "file", size: 42, modifiedAt: "2026-01-01T00:00:00Z" },
      { name: "beta.rs", path: "src/beta.rs", kind: "file", size: 80, modifiedAt: "2026-01-01T00:00:00Z" },
    ],
  };

  const full = buildFileTreeItems(listings, ["src"], "");
  expect(full.map((n) => n.id)).toEqual(["src", "README.md"]);
  expect(full[0].children?.map((n) => n.id)).toEqual(["src/alpha.ts", "src/beta.rs"]);

  const filtered = buildFileTreeItems(listings, [], "beta");
  expect(filtered.length).toBe(1);
  expect(filtered[0].id).toBe("src");
  expect(filtered[0].children?.map((n) => n.id)).toEqual(["src/beta.rs"]);
});

test("buildChangesTreeGroups pins Git merge conflicts at the very top and separates staged/unstaged/untracked", () => {
  const status = parseCheckoutStatus({
    payload: {
      branch: "main",
      isDirty: true,
      hasConflicts: true,
      conflictFiles: ["conflicted.ts"],
      files: [
        { path: "new.txt", indexStatus: "?", worktreeStatus: "?", status: "untracked", staged: false, unstaged: false, untracked: true, conflicted: false },
        { path: "unstaged.ts", indexStatus: " ", worktreeStatus: "M", status: "modified", staged: false, unstaged: true, untracked: false, conflicted: false },
        { path: "both.ts", indexStatus: "M", worktreeStatus: "M", status: "modified", staged: true, unstaged: true, untracked: false, conflicted: false },
        { path: "conflicted.ts", indexStatus: "U", worktreeStatus: "U", status: "conflicted", staged: false, unstaged: false, untracked: false, conflicted: true },
      ],
    },
  });

  const groups = buildChangesTreeGroups(status, "");
  expect(groups.map((g) => g.id)).toEqual(["conflicts", "staged", "unstaged", "untracked"]);
  expect(groups[0].files.map((f) => f.path)).toEqual(["conflicted.ts"]);
  expect(groups[1].files.map((f) => f.path)).toEqual(["both.ts"]);
  expect(groups[2].files.map((f) => f.path)).toEqual(["both.ts", "unstaged.ts"]);
  expect(groups[3].files.map((f) => f.path)).toEqual(["new.txt"]);

  const treeItems = buildChangesTreeItems(status, "");
  expect(treeItems[0].id).toBe("group:conflicts");
  expect(treeItems[0].children?.[0].id).toBe("change:conflicts:conflicted.ts");
});

test("path and entry name guards reject traversal, separators, and reserved keypair names", () => {
  expect(joinRelPath("", "a.ts")).toBe("a.ts");
  expect(joinRelPath("src/ui", "Tree.tsx")).toBe("src/ui/Tree.tsx");
  expect(joinRelPath(".\\src\\ui\\", ".\\Tree.tsx")).toBe("src/ui/Tree.tsx");
  expect(parentRelPath("src/ui/Tree.tsx")).toBe("src/ui");
  expect(parentRelPath(".\\src\\ui\\Tree.tsx")).toBe("src/ui");
  expect(parentRelPath("README.md")).toBe("");

  expect(validateEntryName("notes.md")).toBe("ok");
  expect(validateEntryName("")).toBe("required");
  expect(validateEntryName("../secret")).toBe("invalid");
  expect(validateEntryName("sub/file.ts")).toBe("invalid");
  expect(validateEntryName("sub\\file.ts")).toBe("invalid");
  expect(validateEntryName("client-keypair.json")).toBe("invalid");
  expect(validateEntryName("client-keypair.json.bak")).toBe("invalid");

  expect(validateUploadFileName("ok.bin")).toBe("ok");
  expect(validateUploadFileName("a".repeat(256))).toBe("invalid");
  expect(validateUploadFileName("dir/file.bin")).toBe("invalid");
  expect(computeUploadChunkCount(EXPLORER_UPLOAD_CHUNK_BYTES + 1)).toBe(2);
  expect(computeUploadChunkCount(0)).toBe(0);
});

test("tab builders preserve preview vs pinned semantics and unique ids", () => {
  const preview = buildExplorerFileTab("src/app.ts", false);
  expect(preview.id).toBe("file:src/app.ts");
  expect(preview.kind).toBe("file");
  expect(preview.pinned).toBe(false);

  const pinned = buildExplorerDiffTab("src/app.ts", "conflicts", true);
  expect(pinned.id).toBe("diff:conflicts:src/app.ts");
  expect(pinned.kind).toBe("diff");
  expect(pinned.pinned).toBe(true);
});

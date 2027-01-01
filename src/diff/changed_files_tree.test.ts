import { expect, test } from "nsh/test";
import {
  buildChangedFilesTree,
  changedFilesTreeToEntries,
  collectChangedDirIds,
  compressSingleChildChains,
  flattenChangedFilesTree,
  indexChangedFilesTree,
  type ChangedFileNodeInput,
} from "./changed_files_tree";

function mkFile(
  path: string,
  additions: number,
  deletions: number,
  overrides: Partial<ChangedFileNodeInput> = {},
): ChangedFileNodeInput {
  return {
    path,
    status: "modified",
    staged: false,
    unstaged: true,
    untracked: false,
    conflicted: false,
    additions,
    deletions,
    ...overrides,
  };
}

test("builds sorted hierarchical directory tree with folders before files", () => {
  const tree = buildChangedFilesTree([
    mkFile("README.md", 2, 1),
    mkFile("src/app.ts", 10, 3),
    mkFile("crates/lyrel-daemon/src/diff_service.rs", 20, 5),
    mkFile("AGENTS.md", 1, 0),
  ]);
  const rows = flattenChangedFilesTree(tree);
  expect(rows.map((r) => (r.kind === "folder" ? `${r.dirPath}/` : r.file.path))).toEqual([
    "crates/",
    "crates/lyrel-daemon/",
    "crates/lyrel-daemon/src/",
    "crates/lyrel-daemon/src/diff_service.rs",
    "src/",
    "src/app.ts",
    "AGENTS.md",
    "README.md",
  ]);
});

test("compresses single-child chains and preserves deepest dirPath identity with aggregated stats", () => {
  const raw = buildChangedFilesTree([
    mkFile("crates/lyrel-daemon/src/providers/opencode/service.rs", 102, 18),
    mkFile("crates/lyrel-daemon/src/git_cli.rs", 13, 0),
    mkFile("crates/lyrel-daemon/src/worktrees.rs", 40, 12, { staged: true, unstaged: false }),
  ]);
  const compressed = compressSingleChildChains(raw);
  const rows = flattenChangedFilesTree(compressed);

  expect(rows.map((r) => (r.kind === "folder" ? `${r.displayName} (${r.dirPath})` : r.basename))).toEqual([
    "crates/lyrel-daemon/src (crates/lyrel-daemon/src)",
    "providers/opencode (crates/lyrel-daemon/src/providers/opencode)",
    "service.rs",
    "git_cli.rs",
    "worktrees.rs",
  ]);

  const rootFolder = rows[0];
  expect(rootFolder.kind).toBe("folder");
  if (rootFolder.kind === "folder") {
    expect(rootFolder.additions).toBe(155);
    expect(rootFolder.deletions).toBe(30);
  }

  const subFolder = rows[1];
  expect(subFolder.kind).toBe("folder");
  if (subFolder.kind === "folder") {
    expect(subFolder.additions).toBe(102);
    expect(subFolder.deletions).toBe(18);
  }

  expect(collectChangedDirIds(compressed)).toEqual([
    "dir:crates/lyrel-daemon/src",
    "dir:crates/lyrel-daemon/src/providers/opencode",
  ]);
});

test("collapsing a folder hides descendants while retaining full subtree totals", () => {
  const compressed = compressSingleChildChains(
    buildChangedFilesTree([
      mkFile("src/diff/a.ts", 4, 1),
      mkFile("src/diff/b.ts", 6, 2),
      mkFile("README.md", 1, 0),
    ]),
  );
  const rows = flattenChangedFilesTree(compressed, new Set(["src/diff"]));
  expect(rows.length).toBe(2);
  expect(rows[0].kind).toBe("folder");
  if (rows[0].kind === "folder") {
    expect(rows[0].additions).toBe(10);
    expect(rows[0].deletions).toBe(3);
  }
  expect(rows[1].kind).toBe("file");

  const entries = changedFilesTreeToEntries(compressed);
  expect(entries.length).toBe(2);
  expect(entries[0].id).toBe("dir:src/diff");
  expect(entries[0].expandable).toBe(true);
  expect(entries[0].children?.length).toBe(2);

  const index = indexChangedFilesTree(compressed);
  expect(index.get("file:src/diff/a.ts")?.kind).toBe("file");
});

import { expect, test } from "nsh/test";
import { watchDirectoryTree } from "./explorer_service";
import {
  buildFileTreeItems,
  isHiddenExplorerEntry,
  normalizeRelPath,
} from "./explorer_types";
import type { FsEntryDto } from "lyrel-native";


test("Explorer Files projection hides dotfiles by default and supports deterministic sorting", () => {
  const entries: Record<string, readonly FsEntryDto[]> = {
    "": [
      { name: "zeta.ts", kind: "file", size: 4, modifiedAt: "2026-12-28T00:00:00Z", path: "zeta.ts" },
      { name: ".env", kind: "file", size: 20, modifiedAt: "2026-12-30T00:00:00Z", path: ".env" },
      { name: "alpha.ts", kind: "file", size: 12, modifiedAt: "2026-12-29T00:00:00Z", path: "alpha.ts" },
    ],
  };

  expect(isHiddenExplorerEntry(".env")).toBe(true);
  expect(isHiddenExplorerEntry("alpha.ts")).toBe(false);
  expect(buildFileTreeItems(entries, [], "").map((item) => item.label)).toEqual([
    "alpha.ts",
    "zeta.ts",
  ]);
  expect(
    buildFileTreeItems(entries, [], "", { sortMode: "size", showHidden: true }).map(
      (item) => item.label,
    ),
  ).toEqual([".env", "alpha.ts", "zeta.ts"]);
  expect(
    buildFileTreeItems(entries, [], "", { sortMode: "modified" }).map(
      (item) => item.label,
    ),
  ).toEqual(["alpha.ts", "zeta.ts"]);
});

test("Explorer path projection normalizes separators without changing relative identity", () => {
  expect(normalizeRelPath("\\src\\ui\\button.tsx\\")).toBe("src/ui/button.tsx");
  expect(normalizeRelPath(".\\src\\ui\\button.tsx")).toBe("src/ui/button.tsx");
  expect(normalizeRelPath("./")).toBe("");
  expect(normalizeRelPath(".")).toBe("");
});

test("watchDirectoryTree cleanup is idempotent and safe when host is missing or already disposed", () => {
  const stop = watchDirectoryTree({
    hostId: "missing-host-teardown-test",
    cwd: "C:\\workspace\\repo",
    onDirectoriesChanged: () => undefined,
  });
  stop();
  stop();
});

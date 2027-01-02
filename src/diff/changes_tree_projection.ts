/**
 * Pure projection & status badge helpers for [`ChangesSidePane`].
 */
import type { DiffSnapshotDto } from "lyrel-native";
import { normalizeGitRelPath } from "../editor/git_utils";
import type { getDiffCompareOverride } from "../store/code_review_store";
import type { TreeItem } from "../ui";
import type {
  ChangedFileNodeInput,
  ChangedFilesTreeDirNode,
  ChangedFilesTreeRow,
} from "./changed_files_tree";
import { normalizeDiffPath } from "./diff_projection";

export type ChangesCompareScope = "all" | "uncommitted" | "committed";

export interface StableFileRowFlags {
  readonly primaryGroup: "conflicts" | "staged" | "unstaged" | "untracked";
  readonly isStagedOnly: boolean;
  readonly showDiscard: boolean;
  readonly glyph: string;
  readonly textClass: string;
  readonly boxClass: string;
  readonly basename: string;
  readonly depth: number;
  readonly conflicted: boolean;
}

export function changeFileBaseName(relPath: string): string {
  const norm = normalizeGitRelPath(relPath);
  const idx = norm.lastIndexOf("/");
  return idx >= 0 ? norm.slice(idx + 1) : norm;
}

export function statusGlyphMeta(
  file: Pick<ChangedFileNodeInput, "status" | "conflicted" | "untracked">,
): {
  glyph: string;
  textClass: string;
  boxClass: string;
} {
  if (file.conflicted) {
    return {
      glyph: "!",
      textClass: "text-destructive",
      boxClass: "border-destructive/60 bg-destructive/10",
    };
  }
  const s = file.status.toLowerCase();
  if (file.untracked || s === "added" || s === "add" || s === "untracked") {
    return {
      glyph: "+",
      textClass: "text-diff-add-foreground",
      boxClass: "border-diff-add-foreground/50 bg-diff-add-foreground/10",
    };
  }
  if (s === "deleted" || s === "delete" || s === "removed") {
    return {
      glyph: "−",
      textClass: "text-diff-remove-foreground",
      boxClass: "border-diff-remove-foreground/50 bg-diff-remove-foreground/10",
    };
  }
  if (s === "renamed" || s === "rename") {
    return {
      glyph: "R",
      textClass: "text-info",
      boxClass: "border-info/50 bg-info/10",
    };
  }
  return {
    glyph: "M",
    textClass: "text-warning",
    boxClass: "border-warning/50 bg-warning/10",
  };
}

export function serializeTreeEntries(entries: readonly TreeItem[]): string {
  const parts: string[] = [];
  const walk = (nodes: readonly TreeItem[]) => {
    for (const node of nodes) {
      parts.push(`${node.id}\0${node.label}`);
      if (node.children && node.children.length > 0) {
        parts.push("[");
        walk(node.children);
        parts.push("]");
      }
    }
  };
  walk(entries);
  return parts.join("|");
}

export function computeFolderStatsMap(
  root: ChangedFilesTreeDirNode,
  stats: ReadonlyMap<string, { additions: number; deletions: number }>,
): Map<string, { additions: number; deletions: number }> {
  const map = new Map<string, { additions: number; deletions: number }>();
  const visit = (node: ChangedFilesTreeDirNode): { additions: number; deletions: number } => {
    let additions = 0;
    let deletions = 0;
    for (const child of node.children) {
      if (child.kind === "file") {
        const s = stats.get(normalizeDiffPath(child.file.path));
        if (s) {
          additions += s.additions;
          deletions += s.deletions;
        }
      } else {
        const sub = visit(child);
        additions += sub.additions;
        deletions += sub.deletions;
      }
    }
    const result = { additions, deletions };
    if (node.dirPath) {
      map.set(`dir:${node.dirPath}`, result);
    }
    return result;
  };
  visit(root);
  return map;
}

export function scopeFromCompareOverride(
  override: ReturnType<typeof getDiffCompareOverride>,
): ChangesCompareScope {
  if (!override || override.mode === "working_tree") return "all";
  if (override.mode === "unstaged") return "uncommitted";
  if (override.mode === "staged") return "committed";
  return "all";
}

export function diffCompareParam(scope: ChangesCompareScope): { mode: string } {
  if (scope === "uncommitted") return { mode: "unstaged" };
  if (scope === "committed") return { mode: "staged" };
  return { mode: "working_tree" };
}

export function buildDiffStatsByPath(
  snap: DiffSnapshotDto | null,
): Map<string, { additions: number; deletions: number }> {
  const map = new Map<string, { additions: number; deletions: number }>();
  if (!snap) return map;
  for (const entry of snap.entries) {
    map.set(normalizeDiffPath(entry.path), {
      additions: entry.additions,
      deletions: entry.deletions,
    });
  }
  return map;
}

export function buildStableFileFlagsMap(
  rows: Iterable<ChangedFilesTreeRow>,
): { map: Map<string, StableFileRowFlags>; signature: string } {
  const next = new Map<string, StableFileRowFlags>();
  const sigParts: string[] = [];
  for (const row of rows) {
    if (row.kind !== "file") continue;
    const file = row.file;
    const badge = statusGlyphMeta(file);
    const isStagedOnly =
      file.staged && !file.unstaged && !file.untracked && !file.conflicted;
    const flags: StableFileRowFlags = {
      primaryGroup: row.primaryGroup,
      isStagedOnly,
      showDiscard: !isStagedOnly && !file.conflicted,
      glyph: badge.glyph,
      textClass: badge.textClass,
      boxClass: badge.boxClass,
      basename: row.basename,
      depth: row.depth,
      conflicted: file.conflicted,
    };
    next.set(file.path, flags);
    sigParts.push(
      `${file.path}:${flags.primaryGroup}:${isStagedOnly ? 1 : 0}:${flags.showDiscard ? 1 : 0}:${flags.glyph}:${flags.depth}:${flags.conflicted ? 1 : 0}:${flags.basename}`,
    );
  }
  sigParts.sort();
  return { map: next, signature: sigParts.join("|") };
}

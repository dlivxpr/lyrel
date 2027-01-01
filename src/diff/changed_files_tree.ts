import type { TreeItem } from "../ui";

/** Normalized changed file input shared by the right Changes directory tree. */
export interface ChangedFileNodeInput {
  readonly path: string;
  readonly status: string;
  readonly staged: boolean;
  readonly unstaged: boolean;
  readonly untracked: boolean;
  readonly conflicted: boolean;
  readonly additions: number;
  readonly deletions: number;
}

export interface ChangedFilesTreeFileNode {
  readonly kind: "file";
  readonly file: ChangedFileNodeInput;
  /** Basename, e.g. `"diff_service.rs"`. */
  readonly name: string;
}

export interface ChangedFilesTreeDirNode {
  readonly kind: "dir";
  /** Full uncompressed directory path, e.g. `"crates/lyrel-daemon/src"`; `""` for virtual root. */
  readonly dirPath: string;
  /** Display label; compressed chains join segments with `"/"`. */
  readonly name: string;
  readonly children: ChangedFilesTreeNode[];
}

export type ChangedFilesTreeNode = ChangedFilesTreeFileNode | ChangedFilesTreeDirNode;

export interface ChangedFilesTreeFolderRow {
  readonly kind: "folder";
  readonly id: string;
  readonly dirPath: string;
  readonly displayName: string;
  readonly depth: number;
  readonly additions: number;
  readonly deletions: number;
}

export interface ChangedFilesTreeFileRow {
  readonly kind: "file";
  readonly id: string;
  readonly file: ChangedFileNodeInput;
  readonly basename: string;
  readonly primaryGroup: "conflicts" | "staged" | "unstaged" | "untracked";
  readonly depth: number;
}

export type ChangedFilesTreeRow = ChangedFilesTreeFolderRow | ChangedFilesTreeFileRow;

function normalizeRelPath(raw: string): string {
  return raw
    .trim()
    .replace(/\\/g, "/")
    .replace(/^(?:\.\/)+/, "")
    .replace(/^\/+/, "");
}

function compareAscii(a: string, b: string): number {
  if (a === b) return 0;
  return a < b ? -1 : 1;
}

function sortTree(node: ChangedFilesTreeDirNode): void {
  node.children.sort((a, b) => {
    if (a.kind !== b.kind) {
      return a.kind === "dir" ? -1 : 1;
    }
    return compareAscii(a.name, b.name);
  });
  for (const child of node.children) {
    if (child.kind === "dir") sortTree(child);
  }
}

export function resolvePrimaryChangeGroup(
  file: Pick<ChangedFileNodeInput, "conflicted" | "staged" | "unstaged" | "untracked">,
): "conflicts" | "staged" | "unstaged" | "untracked" {
  if (file.conflicted) return "conflicts";
  if (file.unstaged) return "unstaged";
  if (file.untracked) return "untracked";
  return "staged";
}

/** Builds a sorted hierarchical directory tree (directories before files, ASCII order). */
export function buildChangedFilesTree(
  files: readonly ChangedFileNodeInput[],
): ChangedFilesTreeDirNode {
  const root: ChangedFilesTreeDirNode = {
    kind: "dir",
    dirPath: "",
    name: "",
    children: [],
  };
  const dirByPath = new Map<string, ChangedFilesTreeDirNode>([["", root]]);

  const ensureDir = (dirPath: string): ChangedFilesTreeDirNode => {
    const existing = dirByPath.get(dirPath);
    if (existing) return existing;
    const parts = dirPath.split("/");
    const name = parts[parts.length - 1] ?? dirPath;
    const parentPath = parts.slice(0, -1).join("/");
    const parent = ensureDir(parentPath);
    const node: ChangedFilesTreeDirNode = {
      kind: "dir",
      dirPath,
      name,
      children: [],
    };
    parent.children.push(node);
    dirByPath.set(dirPath, node);
    return node;
  };

  for (const rawFile of files) {
    const normPath = normalizeRelPath(rawFile.path);
    if (!normPath) continue;
    const file: ChangedFileNodeInput = { ...rawFile, path: normPath };
    const parts = normPath.split("/");
    const name = parts[parts.length - 1] ?? normPath;
    const dirPath = parts.slice(0, -1).join("/");
    ensureDir(dirPath).children.push({ kind: "file", file, name });
  }

  sortTree(root);
  return root;
}

function compressNode(node: ChangedFilesTreeDirNode): ChangedFilesTreeDirNode {
  let name = node.name;
  let dirPath = node.dirPath;
  let children = node.children.map((child) =>
    child.kind === "dir" ? compressNode(child) : child,
  );
  while (children.length === 1 && children[0].kind === "dir") {
    const only = children[0];
    name = name ? `${name}/${only.name}` : only.name;
    dirPath = only.dirPath;
    children = only.children;
  }
  return { kind: "dir", dirPath, name, children };
}

/** Collapses single-child directory chains while preserving deepest uncompressed `dirPath` identity. */
export function compressSingleChildChains(
  root: ChangedFilesTreeDirNode,
): ChangedFilesTreeDirNode {
  return {
    ...root,
    children: root.children.map((child) =>
      child.kind === "dir" ? compressNode(child) : child,
    ),
  };
}

interface DirStats {
  additions: number;
  deletions: number;
}

function computeDirStats(
  root: ChangedFilesTreeDirNode,
): Map<ChangedFilesTreeDirNode, DirStats> {
  const stats = new Map<ChangedFilesTreeDirNode, DirStats>();
  const visit = (node: ChangedFilesTreeDirNode): DirStats => {
    let additions = 0;
    let deletions = 0;
    for (const child of node.children) {
      if (child.kind === "file") {
        additions += child.file.additions;
        deletions += child.file.deletions;
      } else {
        const sub = visit(child);
        additions += sub.additions;
        deletions += sub.deletions;
      }
    }
    const result = { additions, deletions };
    stats.set(node, result);
    return result;
  };
  visit(root);
  return stats;
}

/** Flattens a (compressed) changed-files tree into depth-tagged rows with aggregated folder stats. */
export function flattenChangedFilesTree(
  root: ChangedFilesTreeDirNode,
  collapsedDirPaths: ReadonlySet<string> = new Set(),
): ChangedFilesTreeRow[] {
  const stats = computeDirStats(root);
  const rows: ChangedFilesTreeRow[] = [];

  const walk = (node: ChangedFilesTreeDirNode, depth: number): void => {
    for (const child of node.children) {
      if (child.kind === "file") {
        const primaryGroup = resolvePrimaryChangeGroup(child.file);
        rows.push({
          kind: "file",
          id: `file:${child.file.path}`,
          file: child.file,
          basename: child.name,
          primaryGroup,
          depth,
        });
        continue;
      }
      const dirStat = stats.get(child) ?? { additions: 0, deletions: 0 };
      rows.push({
        kind: "folder",
        id: `dir:${child.dirPath}`,
        dirPath: child.dirPath,
        displayName: child.name,
        depth,
        additions: dirStat.additions,
        deletions: dirStat.deletions,
      });
      if (!collapsedDirPaths.has(child.dirPath)) {
        walk(child, depth + 1);
      }
    }
  };

  walk(root, 0);
  return rows;
}

/** Collects every directory node ID (`dir:<dirPath>`) for default expansion in `<Tree>`. */
export function collectChangedDirIds(root: ChangedFilesTreeDirNode): string[] {
  const ids: string[] = [];
  const walk = (node: ChangedFilesTreeDirNode): void => {
    for (const child of node.children) {
      if (child.kind === "dir") {
        ids.push(`dir:${child.dirPath}`);
        walk(child);
      }
    }
  };
  walk(root);
  return ids;
}

/** Converts a compressed changed-files tree into nested `TreeItem[]` for `src/ui` `<Tree>`. */
export function changedFilesTreeToEntries(
  root: ChangedFilesTreeDirNode,
): TreeItem[] {
  const convert = (nodes: readonly ChangedFilesTreeNode[]): TreeItem[] =>
    nodes.map((node) => {
      if (node.kind === "file") {
        return {
          id: `file:${node.file.path}`,
          label: node.name,
        };
      }
      return {
        id: `dir:${node.dirPath}`,
        label: node.name,
        expandable: true,
        children: convert(node.children),
      };
    });
  return convert(root.children);
}

/** Builds a map of `dir:<dirPath>` and `file:<path>` metadata for fast row rendering. */
export function indexChangedFilesTree(
  root: ChangedFilesTreeDirNode,
): Map<string, ChangedFilesTreeRow> {
  const map = new Map<string, ChangedFilesTreeRow>();
  for (const row of flattenChangedFilesTree(root)) {
    map.set(row.id, row);
  }
  return map;
}

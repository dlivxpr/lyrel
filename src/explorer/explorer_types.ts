/**
 * Pure domain types, tree builders, Git change groupers, and path/upload guards
 * for the cross-platform **Explorer sidebar** (`Files` & `Changes` dual trees).
 */
import type { FsEntryDto } from "lyrel-native";
import type { WorkspaceTabEntry } from "../store/editor_buffers_store";
import type { TreeItem } from "../ui";

/** Streaming binary upload chunk size matching `lyrel-protocol` `file-transfer` (`256 KiB`). */
export const EXPLORER_UPLOAD_CHUNK_BYTES = 256 * 1024;

/** Maximum allowed upload size matching `lyrel-daemon` (`50 MiB`). */
export const EXPLORER_MAX_UPLOAD_BYTES = 50 * 1024 * 1024;

/** Maximum allowed upload filename length in UTF-8 bytes. */
export const EXPLORER_MAX_UPLOAD_NAME_BYTES = 255;

export type ChangeGroupId = "conflicts" | "staged" | "unstaged" | "untracked";

export interface CheckoutStatusFileView {
  readonly path: string;
  readonly oldPath?: string;
  readonly indexStatus: string;
  readonly worktreeStatus: string;
  readonly status: string;
  readonly staged: boolean;
  readonly unstaged: boolean;
  readonly untracked: boolean;
  readonly conflicted: boolean;
}

export interface CheckoutStatusView {
  readonly branch: string | null;
  readonly isDirty: boolean;
  readonly hasConflicts: boolean;
  readonly conflictFiles: readonly string[];
  readonly files: readonly CheckoutStatusFileView[];
}

export interface ChangeTreeGroup {
  readonly id: ChangeGroupId;
  readonly files: readonly CheckoutStatusFileView[];
}

export interface ChangeNodeMeta {
  readonly group: ChangeGroupId;
  readonly file: CheckoutStatusFileView;
}

/** Supported Files-tree ordering modes. */
export type ExplorerSortMode = "name" | "modified" | "size";

/** Paseo-aligned per-level tree indentation (`16px`) and indent guide center (`7.5px`). */
export const TREE_INDENT_PER_LEVEL = 16;

/** Computes pixel offsets for vertical `bg-tree-guide` ancestor lines inside a row. */
export function treeIndentGuideOffsets(depth: number): number[] {
  const safeDepth = Math.max(0, Math.floor(depth));
  const chevronCenter = 7;
  return Array.from({ length: safeDepth }, (_, level) => level * TREE_INDENT_PER_LEVEL + chevronCenter);
}

/** Normalized Git commit summary returned by `HostApi.checkoutCommitsList`. */
export interface CommitSummaryView {
  readonly sha: string;
  readonly shortSha: string;
  readonly parents: readonly string[];
  readonly authorName: string;
  readonly authorEmail: string;
  readonly committedAt: string;
  readonly subject: string;
}

/** Parses `checkout.commits.list.response` safely (never throws on malformed payloads). */
export function parseCheckoutCommits(raw: unknown): CommitSummaryView[] {
  if (!raw || typeof raw !== "object") return [];
  const root = raw as Record<string, unknown>;
  const payload =
    root.payload && typeof root.payload === "object"
      ? (root.payload as Record<string, unknown>)
      : root;
  const list = Array.isArray(payload.commits) ? payload.commits : [];
  const out: CommitSummaryView[] = [];
  for (const item of list) {
    if (!item || typeof item !== "object") continue;
    const rec = item as Record<string, unknown>;
    const sha = typeof rec.sha === "string" ? rec.sha.trim() : "";
    if (!sha) continue;
    const shortSha =
      typeof rec.shortSha === "string" && rec.shortSha.trim()
        ? rec.shortSha.trim()
        : sha.slice(0, 7);
    const parents = Array.isArray(rec.parents)
      ? rec.parents.filter((p): p is string => typeof p === "string" && p.trim().length > 0)
      : [];
    out.push({
      sha,
      shortSha,
      parents,
      authorName: typeof rec.authorName === "string" ? rec.authorName : "",
      authorEmail: typeof rec.authorEmail === "string" ? rec.authorEmail : "",
      committedAt: typeof rec.committedAt === "string" ? rec.committedAt : "",
      subject: typeof rec.subject === "string" ? rec.subject : "",
    });
  }
  return out;
}

/** Formats an ISO commit timestamp into a compact relative time label (`5m`, `2h`, `3d`). */
export function formatRelativeCommitTime(isoDate: string, nowMs = Date.now()): string {
  const ts = Date.parse(isoDate);
  if (!Number.isFinite(ts)) return "";
  const diffSec = Math.max(0, Math.floor((nowMs - ts) / 1000));
  if (diffSec < 60) return "now";
  const mins = Math.floor(diffSec / 60);
  if (mins < 60) return `${mins}m`;
  const hours = Math.floor(mins / 60);
  if (hours < 24) return `${hours}h`;
  const days = Math.floor(hours / 24);
  if (days < 30) return `${days}d`;
  const months = Math.floor(days / 30);
  if (months < 12) return `${months}mo`;
  return `${Math.floor(months / 12)}y`;
}

/** Pure Files-tree projection options. */
export interface FileTreeOptions {
  readonly sortMode?: ExplorerSortMode;
  readonly showHidden?: boolean;
}

/** Returns whether a basename is hidden by the Files-tree default policy. */
export function isHiddenExplorerEntry(name: string): boolean {
  const trimmed = name.trim();
  return trimmed.startsWith(".") && trimmed !== "." && trimmed !== "..";
}

/** Normalizes a repo-relative path to forward slashes without leading/trailing slashes or `./`. */
export function normalizeRelPath(raw: string): string {
  const normalized = raw
    .trim()
    .replace(/\\/g, "/")
    .replace(/^(?:\.\/)+/, "")
    .replace(/^\/+/, "")
    .replace(/\/+$/, "");
  return normalized === "." ? "" : normalized;
}

/** Joins a repo-relative parent path with a child entry name. */
export function joinRelPath(parent: string, name: string): string {
  const p = normalizeRelPath(parent);
  const n = normalizeRelPath(name);
  if (!p) return n;
  if (!n) return p;
  return `${p}/${n}`;
}

/** Returns the parent repo-relative directory path (or `""` for root entries). */
export function parentRelPath(relPath: string): string {
  const norm = normalizeRelPath(relPath);
  const idx = norm.lastIndexOf("/");
  return idx < 0 ? "" : norm.slice(0, idx);
}

/** Returns the basename of a repo-relative path. */
export function baseName(relPath: string): string {
  const norm = normalizeRelPath(relPath);
  const idx = norm.lastIndexOf("/");
  return idx < 0 ? norm : norm.slice(idx + 1);
}

/** Validates a new/renamed file or folder entry name against traversal and reserved keys. */
export function validateEntryName(raw: string): "ok" | "required" | "invalid" {
  const trimmed = raw.trim();
  if (!trimmed) return "required";
  if (
    trimmed === "." ||
    trimmed === ".." ||
    trimmed.includes("/") ||
    trimmed.includes("\\") ||
    trimmed.includes("\0") ||
    trimmed.includes("..")
  ) {
    return "invalid";
  }
  const lower = trimmed.toLowerCase();
  if (lower.startsWith("client-keypair.json")) {
    return "invalid";
  }
  return "ok";
}

function utf8ByteLength(value: string): number {
  let bytes = 0;
  for (let i = 0; i < value.length; i += 1) {
    const code = value.charCodeAt(i);
    if (code <= 0x7f) {
      bytes += 1;
    } else if (code <= 0x7ff) {
      bytes += 2;
    } else if (code >= 0xd800 && code <= 0xdbff) {
      bytes += 4;
      i += 1;
    } else {
      bytes += 3;
    }
  }
  return bytes;
}

/** Encodes a JS string into UTF-8 bytes without relying on Node `Buffer` or DOM `TextEncoder`. */
export function encodeUtf8Bytes(value: string): Uint8Array {
  const out: number[] = [];
  for (let i = 0; i < value.length; i += 1) {
    let code = value.charCodeAt(i);
    if (code >= 0xd800 && code <= 0xdbff && i + 1 < value.length) {
      const next = value.charCodeAt(i + 1);
      if (next >= 0xdc00 && next <= 0xdfff) {
        code = 0x10000 + ((code - 0xd800) << 10) + (next - 0xdc00);
        i += 1;
      }
    }
    if (code <= 0x7f) {
      out.push(code);
    } else if (code <= 0x7ff) {
      out.push(0xc0 | (code >> 6), 0x80 | (code & 0x3f));
    } else if (code <= 0xffff) {
      out.push(0xe0 | (code >> 12), 0x80 | ((code >> 6) & 0x3f), 0x80 | (code & 0x3f));
    } else {
      out.push(
        0xf0 | (code >> 18),
        0x80 | ((code >> 12) & 0x3f),
        0x80 | ((code >> 6) & 0x3f),
        0x80 | (code & 0x3f),
      );
    }
  }
  return new Uint8Array(out);
}

/** Validates an upload filename (`1..=255` UTF-8 bytes, no separators or reserved names). */
export function validateUploadFileName(raw: string): "ok" | "invalid" {
  const check = validateEntryName(raw);
  if (check !== "ok") return "invalid";
  const byteLen = utf8ByteLength(raw.trim());
  if (byteLen === 0 || byteLen > EXPLORER_MAX_UPLOAD_NAME_BYTES) return "invalid";
  return "ok";
}

/** Returns the number of `256 KiB` chunks needed to stream `byteLength` bytes. */
export function computeUploadChunkCount(byteLength: number): number {
  if (byteLength <= 0) return 0;
  return Math.ceil(byteLength / EXPLORER_UPLOAD_CHUNK_BYTES);
}

/** Parses a daemon `checkout_status_response` / mutation `status` object safely. */
export function parseCheckoutStatus(raw: unknown): CheckoutStatusView {
  if (!raw || typeof raw !== "object") {
    return {
      branch: null,
      isDirty: false,
      hasConflicts: false,
      conflictFiles: [],
      files: [],
    };
  }
  const root = raw as Record<string, unknown>;
  const payload =
    root.payload && typeof root.payload === "object"
      ? (root.payload as Record<string, unknown>)
      : root;
  const nestedStatus =
    payload.status && typeof payload.status === "object"
      ? (payload.status as Record<string, unknown>)
      : payload;

  const conflictFiles = Array.isArray(nestedStatus.conflictFiles)
    ? nestedStatus.conflictFiles
        .filter((item): item is string => typeof item === "string")
        .map(normalizeRelPath)
    : [];
  const conflictSet = new Set(conflictFiles);

  const rawFiles = Array.isArray(nestedStatus.files) ? nestedStatus.files : [];
  const files: CheckoutStatusFileView[] = rawFiles
    .filter((item): item is Record<string, unknown> => Boolean(item && typeof item === "object"))
    .map((item) => {
      const path = normalizeRelPath(String(item.path ?? ""));
      const conflicted = Boolean(item.conflicted) || conflictSet.has(path);
      return {
        path,
        oldPath: typeof item.oldPath === "string" ? normalizeRelPath(item.oldPath) : undefined,
        indexStatus: typeof item.indexStatus === "string" ? item.indexStatus : " ",
        worktreeStatus: typeof item.worktreeStatus === "string" ? item.worktreeStatus : " ",
        status: conflicted
          ? "conflicted"
          : typeof item.status === "string"
            ? item.status
            : "modified",
        staged: Boolean(item.staged) && !conflicted,
        unstaged: Boolean(item.unstaged) && !conflicted,
        untracked: Boolean(item.untracked) && !conflicted,
        conflicted,
      };
    })
    .filter((f) => f.path.length > 0);

  // Ensure any conflict file listed in `conflictFiles` without a matching entry still surfaces.
  const seen = new Set(files.map((f) => f.path));
  for (const cp of conflictFiles) {
    if (!cp || seen.has(cp)) continue;
    files.push({
      path: cp,
      indexStatus: "U",
      worktreeStatus: "U",
      status: "conflicted",
      staged: false,
      unstaged: false,
      untracked: false,
      conflicted: true,
    });
  }

  return {
    branch: typeof nestedStatus.branch === "string" ? nestedStatus.branch : null,
    isDirty: Boolean(nestedStatus.isDirty) || files.length > 0,
    hasConflicts: Boolean(nestedStatus.hasConflicts) || conflictFiles.length > 0 || files.some((f) => f.conflicted),
    conflictFiles: conflictFiles.length > 0 ? conflictFiles : files.filter((f) => f.conflicted).map((f) => f.path),
    files,
  };
}

function sortEntries(
  entries: readonly FsEntryDto[],
  sortMode: ExplorerSortMode,
): FsEntryDto[] {
  return [...entries].sort((a, b) => {
    const aDir = a.kind === "directory" ? 0 : 1;
    const bDir = b.kind === "directory" ? 0 : 1;
    if (aDir !== bDir) return aDir - bDir;
    if (sortMode === "size") {
      const bySize = b.size - a.size;
      if (bySize !== 0) return bySize;
    } else if (sortMode === "modified") {
      const byModified = String(b.modifiedAt ?? "").localeCompare(String(a.modifiedAt ?? ""));
      if (byModified !== 0) return byModified;
    }
    return a.name.toLowerCase().localeCompare(b.name.toLowerCase());
  });
}

/**
 * Builds hierarchical `TreeItem[]` from directory listings keyed by normalized relative path.
 * When `filterQuery` is non-empty, preserves matching descendants and their ancestor folders.
 */
export function buildFileTreeItems(
  entriesByDir: Readonly<Record<string, readonly FsEntryDto[]>>,
  expandedPaths: readonly string[],
  filterQuery: string,
  options: FileTreeOptions = {},
): TreeItem[] {
  const needle = filterQuery.trim().toLowerCase();
  const sortMode = options.sortMode ?? "name";
  const showHidden = options.showHidden ?? false;
  const expandedSet = new Set(expandedPaths.map(normalizeRelPath));

  const buildDir = (dirPath: string): TreeItem[] => {
    const raw = entriesByDir[normalizeRelPath(dirPath)];
    if (!raw || raw.length === 0) return [];
    const sorted = sortEntries(raw, sortMode);
    const out: TreeItem[] = [];

    for (const entry of sorted) {
      if (!showHidden && isHiddenExplorerEntry(entry.name)) continue;
      const rel = normalizeRelPath(entry.path || joinRelPath(dirPath, entry.name));
      const isFolder = entry.kind === "directory";
      const selfMatches =
        !needle ||
        entry.name.toLowerCase().includes(needle) ||
        rel.toLowerCase().includes(needle);

      if (isFolder) {
        const shouldTraverse = needle.length > 0 || expandedSet.has(rel) || rel in entriesByDir;
        const children = shouldTraverse ? buildDir(rel) : [];
        if (needle.length > 0 && !selfMatches && children.length === 0) {
          continue;
        }
        out.push({
          id: rel,
          label: entry.name,
          expandable: true,
          children,
        });
      } else {
        if (!selfMatches) continue;
        out.push({
          id: rel,
          label: entry.name,
        });
      }
    }
    return out;
  };

  return buildDir("");
}

/**
 * Groups changed files into strict display order with **Git merge conflict** files pinned first:
 * `conflicts` → `staged` → `unstaged` → `untracked`.
 */
export function buildChangesTreeGroups(
  status: CheckoutStatusView,
  filterQuery: string,
): ChangeTreeGroup[] {
  const needle = filterQuery.trim().toLowerCase();
  const matches = (file: CheckoutStatusFileView) =>
    !needle || file.path.toLowerCase().includes(needle);

  const byPath = (a: CheckoutStatusFileView, b: CheckoutStatusFileView) =>
    a.path.toLowerCase().localeCompare(b.path.toLowerCase());

  const conflicts = status.files.filter((f) => f.conflicted && matches(f)).sort(byPath);
  const staged = status.files.filter((f) => f.staged && !f.conflicted && matches(f)).sort(byPath);
  const unstaged = status.files.filter((f) => f.unstaged && !f.conflicted && matches(f)).sort(byPath);
  const untracked = status.files.filter((f) => f.untracked && !f.conflicted && matches(f)).sort(byPath);

  const groups: ChangeTreeGroup[] = [];
  if (conflicts.length > 0) groups.push({ id: "conflicts", files: conflicts });
  if (staged.length > 0) groups.push({ id: "staged", files: staged });
  if (unstaged.length > 0) groups.push({ id: "unstaged", files: unstaged });
  if (untracked.length > 0) groups.push({ id: "untracked", files: untracked });
  return groups;
}

/** Builds hierarchical `TreeItem[]` for the Changes `Tree` with conflict group pinned first. */
export function buildChangesTreeItems(
  status: CheckoutStatusView,
  filterQuery: string,
  labelForGroup?: (group: ChangeGroupId) => string,
): TreeItem[] {
  return buildChangesTreeGroups(status, filterQuery).map((group) => ({
    id: `group:${group.id}`,
    label: labelForGroup ? labelForGroup(group.id) : group.id,
    children: group.files.map((file) => ({
      id: `change:${group.id}:${file.path}`,
      label: baseName(file.path),
    })),
  }));
}

/** Parses a Changes tree item id back to `{ group, path }`. */
export function parseChangeNodeId(
  nodeId: string,
): { group: ChangeGroupId; path: string } | null {
  if (!nodeId.startsWith("change:")) return null;
  const rest = nodeId.slice("change:".length);
  const sep = rest.indexOf(":");
  if (sep <= 0) return null;
  const group = rest.slice(0, sep);
  if (
    group !== "conflicts" &&
    group !== "staged" &&
    group !== "unstaged" &&
    group !== "untracked"
  ) {
    return null;
  }
  const path = rest.slice(sep + 1);
  return path ? { group, path } : null;
}

/** Builds a preview or pinned file `WorkspaceTabEntry`. */
export function buildExplorerFileTab(
  relPath: string,
  pinned: boolean,
): Omit<WorkspaceTabEntry, "active"> {
  const norm = normalizeRelPath(relPath);
  return {
    id: `file:${norm}`,
    kind: "file",
    title: baseName(norm) || norm,
    path: norm,
    pinned,
  };
}

/** Builds a preview or pinned diff `WorkspaceTabEntry`. */
export function buildExplorerDiffTab(
  relPath: string,
  section: ChangeGroupId,
  pinned: boolean,
): Omit<WorkspaceTabEntry, "active"> {
  const norm = normalizeRelPath(relPath);
  return {
    id: `diff:${section}:${norm}`,
    kind: "diff",
    title: baseName(norm) || norm,
    path: norm,
    pinned,
  };
}

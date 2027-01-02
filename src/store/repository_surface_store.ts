/**
 * Single-owner store for **Directory-backed surfaces** keyed strictly by
 * `(serverId, cwd)`: Git status, Git diff projection/stream, **Change request**
 * status & timeline, file preview contents, and directory listings.
 *
 * Two **Workspaces** pointing at the same directory intentionally observe the
 * exact same snapshots from this store. All internal signals remain private.
 */
import { batch, signal } from "nsh";
import type {
  DiffSnapshotDto,
  DiffStreamEventDto,
  FsEntryDto,
} from "lyrel-native";

export interface DirectoryListingSnapshot {
  readonly cwd: string;
  readonly path: string;
  readonly entries: readonly FsEntryDto[];
  readonly updatedAt: number;
}

export interface FilePreviewSnapshot {
  readonly cwd: string;
  readonly path: string;
  readonly content: string | null;
  readonly contentEncoding: string;
  readonly isBinary: boolean;
  readonly mimeType: string;
  readonly revision: string;
  readonly modifiedAt: string;
  readonly size: number;
  readonly notModified?: boolean;
}

export interface ChangeRequestSurfaceState {
  readonly status: Record<string, unknown> | null;
  readonly timelines: Readonly<Record<string, Record<string, unknown>>>;
}

export const DEFAULT_DIFF_COMPARE_KEY = "default";

const EMPTY_CR_STATE: ChangeRequestSurfaceState = {
  status: null,
  timelines: {},
};

// ── Private Directory-backed signals: keyed strictly by `(serverId, cwd)` ────

const gitStatusByDir = signal<Record<string, Record<string, unknown>>>({});
const gitDiffsByDir = signal<Record<string, Record<string, DiffSnapshotDto>>>({});
const changeRequestsByDir = signal<Record<string, ChangeRequestSurfaceState>>({});
const filePreviewsByDir = signal<Record<string, Record<string, FilePreviewSnapshot>>>({});
const dirListingsByDir = signal<Record<string, Record<string, DirectoryListingSnapshot>>>({});

// ── Normalization helpers ────────────────────────────────────────────────────

/** Normalizes a directory path identically to `lyrel-native`'s `normalize_dir_key_cwd`. */
export function normalizeSurfaceCwd(cwd: string): string {
  let s = cwd.trim().replace(/\\/g, "/");
  while (s.length > 1 && s.endsWith("/")) {
    if (s.length === 3 && s[1] === ":") {
      break;
    }
    s = s.slice(0, -1);
  }
  if (s.length >= 2 && /[A-Za-z]/.test(s[0]) && s[1] === ":") {
    s = s[0].toLowerCase() + s.slice(1);
  }
  return s;
}

/** Canonical `(serverId, cwd)` key for every **Directory-backed surface**. */
export function directoryKey(serverId: string, cwd: string): string {
  return `${serverId.trim()}::${normalizeSurfaceCwd(cwd)}`;
}

function normalizeRelPath(relPath: string): string {
  return relPath
    .trim()
    .replace(/\\/g, "/")
    .replace(/^(?:\.\/)+/, "")
    .replace(/^\/+/, "");
}

function normalizeDiffKey(compareKey?: string): string {
  const k = compareKey?.trim();
  return k && k.length > 0 ? k : DEFAULT_DIFF_COMPARE_KEY;
}

// ── Accessors & mutators ─────────────────────────────────────────────────────

export function getGitStatus(
  serverId: string,
  cwd: string,
): Record<string, unknown> | null {
  return gitStatusByDir()[directoryKey(serverId, cwd)] ?? null;
}

export function setGitStatus(
  serverId: string,
  cwd: string,
  status: Record<string, unknown> | null,
): void {
  const key = directoryKey(serverId, cwd);
  const next = { ...gitStatusByDir() };
  if (status === null) {
    delete next[key];
  } else {
    next[key] = status;
  }
  gitStatusByDir.set(next);
}

export function getGitDiff(
  serverId: string,
  cwd: string,
  compareKey?: string,
): DiffSnapshotDto | null {
  const bucket = gitDiffsByDir()[directoryKey(serverId, cwd)];
  if (!bucket) return null;
  return bucket[normalizeDiffKey(compareKey)] ?? null;
}

export function setGitDiff(
  serverId: string,
  cwd: string,
  snapshot: DiffSnapshotDto | null,
  compareKey?: string,
): void {
  const dirKey = directoryKey(serverId, cwd);
  const cmpKey = normalizeDiffKey(compareKey);
  const current = gitDiffsByDir();
  const prevBucket = current[dirKey] ?? {};
  const nextBucket = { ...prevBucket };
  if (snapshot === null) {
    delete nextBucket[cmpKey];
  } else {
    nextBucket[cmpKey] = snapshot;
  }
  gitDiffsByDir.set({ ...current, [dirKey]: nextBucket });
}

/** Feeds a reassembled `HostApi.onDiffEvent` snapshot into its `(serverId, cwd)` bucket. */
export function applyDiffStreamEvent(event: DiffStreamEventDto): void {
  setGitDiff(event.serverId, event.cwd, event.snapshot, event.compareKey);
}

export function getChangeRequestState(
  serverId: string,
  cwd: string,
): ChangeRequestSurfaceState {
  return changeRequestsByDir()[directoryKey(serverId, cwd)] ?? EMPTY_CR_STATE;
}

export function setChangeRequestStatus(
  serverId: string,
  cwd: string,
  status: Record<string, unknown> | null,
): void {
  const key = directoryKey(serverId, cwd);
  const current = changeRequestsByDir();
  const prev = current[key] ?? EMPTY_CR_STATE;
  changeRequestsByDir.set({
    ...current,
    [key]: { ...prev, status },
  });
}

export function setChangeRequestTimeline(
  serverId: string,
  cwd: string,
  number: number,
  timeline: Record<string, unknown>,
): void {
  const key = directoryKey(serverId, cwd);
  const current = changeRequestsByDir();
  const prev = current[key] ?? EMPTY_CR_STATE;
  changeRequestsByDir.set({
    ...current,
    [key]: {
      ...prev,
      timelines: { ...prev.timelines, [String(number)]: timeline },
    },
  });
}

export function getFilePreview(
  serverId: string,
  cwd: string,
  relPath: string,
): FilePreviewSnapshot | null {
  const bucket = filePreviewsByDir()[directoryKey(serverId, cwd)];
  if (!bucket) return null;
  return bucket[normalizeRelPath(relPath)] ?? null;
}

export function setFilePreview(
  serverId: string,
  cwd: string,
  relPath: string,
  preview: FilePreviewSnapshot | null,
): void {
  const dirKey = directoryKey(serverId, cwd);
  const normPath = normalizeRelPath(relPath);
  const current = filePreviewsByDir();
  const nextBucket = { ...(current[dirKey] ?? {}) };
  if (preview === null) {
    delete nextBucket[normPath];
  } else {
    nextBucket[normPath] = preview;
  }
  filePreviewsByDir.set({ ...current, [dirKey]: nextBucket });
}

export function getDirectoryListing(
  serverId: string,
  cwd: string,
  relPath = "",
): DirectoryListingSnapshot | null {
  const bucket = dirListingsByDir()[directoryKey(serverId, cwd)];
  if (!bucket) return null;
  return bucket[normalizeRelPath(relPath)] ?? null;
}

export function setDirectoryListing(
  serverId: string,
  cwd: string,
  relPath: string,
  listing: DirectoryListingSnapshot | null,
): void {
  const dirKey = directoryKey(serverId, cwd);
  const normPath = normalizeRelPath(relPath);
  const current = dirListingsByDir();
  const nextBucket = { ...(current[dirKey] ?? {}) };
  if (listing === null) {
    delete nextBucket[normPath];
  } else {
    nextBucket[normPath] = listing;
  }
  dirListingsByDir.set({ ...current, [dirKey]: nextBucket });
}

/** Resets every directory-backed surface map (for clean test isolation). */
export function resetRepositorySurfaceStore(): void {
  batch(() => {
    gitStatusByDir.set({});
    gitDiffsByDir.set({});
    changeRequestsByDir.set({});
    filePreviewsByDir.set({});
    dirListingsByDir.set({});
  });
}

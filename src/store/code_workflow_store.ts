/**
 * Client dual-keying isolation store for Slice 3 code workflow surfaces.
 *
 * Enforces the irreversible separation between:
 * - **Directory-backed surfaces** keyed strictly by `(serverId, cwd)`:
 *   Git status, Git diff projection/stream, **Change request** status & timeline,
 *   file preview contents, and directory listings.
 * - **Workspace-owned state** keyed strictly by `workspaceId`:
 *   Review draft comments, diff compare baseline override, **Composer** draft &
 *   attachments, **Explorer sidebar** expanded paths & selected node, and open
 *   **Tabs** (preview vs pinned).
 *
 * All internal signals remain private; callers interact exclusively through
 * exported read accessors and mutation helpers.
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

export interface ReviewDraftComment {
  readonly id: string;
  readonly filePath: string;
  readonly side: "old" | "new";
  readonly lineNumber: number;
  readonly body: string;
  readonly createdAt: number;
  readonly updatedAt: number;
}

export interface DiffCompareOverride {
  readonly mode: "working_tree" | "staged" | "unstaged" | "range" | "commit";
  readonly base?: string;
  readonly head?: string;
  readonly mergeBase?: string;
  readonly ignoreWhitespace?: boolean;
}

export interface ComposerDraftAttachment {
  readonly id: string;
  readonly kind: string;
  readonly label: string;
  readonly payload: unknown;
}

export interface WorkspaceComposerDraft {
  readonly text: string;
  readonly attachments: readonly ComposerDraftAttachment[];
}

export interface ExplorerTreeState {
  readonly expandedPaths: readonly string[];
  readonly selectedPath: string | null;
  readonly filterQuery: string;
  readonly sortMode: "name" | "modified" | "size";
  readonly showHidden: boolean;
}

export interface WorkspaceTabEntry {
  readonly id: string;
  readonly kind: "agent" | "terminal" | "file" | "diff" | "forge" | "browser" | "plugin";
  readonly title: string;
  readonly path?: string;
  readonly pinned: boolean;
  readonly active: boolean;
}

export interface DiffFocusTarget {
  readonly path: string;
  readonly section?: "staged" | "unstaged" | "untracked" | "committed";
  readonly hunkId?: string;
  readonly line?: number;
  readonly nonce: number;
}

export interface EditorJumpTarget {
  readonly path: string;
  readonly line?: number;
  readonly column?: number;
  readonly preview?: boolean;
  readonly nonce: number;
}

const DEFAULT_DIFF_KEY = "default";

const EMPTY_COMPOSER_DRAFT: WorkspaceComposerDraft = {
  text: "",
  attachments: [],
};

const EMPTY_EXPLORER_STATE: ExplorerTreeState = {
  expandedPaths: [],
  selectedPath: null,
  filterQuery: "",
  sortMode: "name",
  showHidden: false,
};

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

// ── Private Workspace-owned signals: keyed strictly by `workspaceId` ─────────

const reviewDraftsByWs = signal<Record<string, ReviewDraftComment[]>>({});
const diffCompareOverrideByWs = signal<Record<string, DiffCompareOverride | null>>({});
const composerDraftByWs = signal<Record<string, WorkspaceComposerDraft>>({});
const explorerTreeByWs = signal<Record<string, ExplorerTreeState>>({});
const openTabsByWs = signal<Record<string, WorkspaceTabEntry[]>>({});
const diffFocusTargetByWs = signal<Record<string, DiffFocusTarget | null>>({});
const editorJumpTargetByWs = signal<Record<string, EditorJumpTarget | null>>({});
const editorDirtyPathsByWs = signal<Record<string, readonly string[]>>({});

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
  return k && k.length > 0 ? k : DEFAULT_DIFF_KEY;
}

// ── Directory-backed surface accessors & mutators `(serverId, cwd)` ──────────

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

// ── Workspace-owned state accessors & mutators `workspaceId` ─────────────────

export function getReviewDrafts(workspaceId: string): readonly ReviewDraftComment[] {
  return reviewDraftsByWs()[workspaceId] ?? [];
}

export function addReviewDraft(
  workspaceId: string,
  comment: ReviewDraftComment,
): void {
  const current = reviewDraftsByWs();
  const prev = current[workspaceId] ?? [];
  reviewDraftsByWs.set({
    ...current,
    [workspaceId]: [...prev, comment],
  });
}

export function updateReviewDraft(
  workspaceId: string,
  draftId: string,
  body: string,
  updatedAt = Date.now(),
): void {
  const current = reviewDraftsByWs();
  const prev = current[workspaceId];
  if (!prev) return;
  reviewDraftsByWs.set({
    ...current,
    [workspaceId]: prev.map((c) => (c.id === draftId ? { ...c, body, updatedAt } : c)),
  });
}

export function removeReviewDraft(workspaceId: string, draftId: string): void {
  const current = reviewDraftsByWs();
  const prev = current[workspaceId];
  if (!prev) return;
  reviewDraftsByWs.set({
    ...current,
    [workspaceId]: prev.filter((c) => c.id !== draftId),
  });
}

export function clearReviewDrafts(workspaceId: string): void {
  const current = { ...reviewDraftsByWs() };
  delete current[workspaceId];
  reviewDraftsByWs.set(current);
}

export function countReviewDraftsByFile(
  workspaceId: string,
): Readonly<Record<string, number>> {
  const counts: Record<string, number> = {};
  for (const draft of getReviewDrafts(workspaceId)) {
    const key = normalizeRelPath(draft.filePath);
    counts[key] = (counts[key] ?? 0) + 1;
  }
  return counts;
}

export function getDiffCompareOverride(
  workspaceId: string,
): DiffCompareOverride | null {
  return diffCompareOverrideByWs()[workspaceId] ?? null;
}

export function setDiffCompareOverride(
  workspaceId: string,
  override: DiffCompareOverride | null,
): void {
  const next = { ...diffCompareOverrideByWs() };
  if (override === null) {
    delete next[workspaceId];
  } else {
    next[workspaceId] = override;
  }
  diffCompareOverrideByWs.set(next);
}

export function getActiveDiffCompareKey(workspaceId: string): string {
  const override = getDiffCompareOverride(workspaceId);
  if (!override || override.mode === "working_tree") {
    return DEFAULT_DIFF_KEY;
  }
  if (override.mode === "unstaged" || override.mode === "staged") {
    return override.mode;
  }
  if (override.mode === "commit") {
    return `commit:${override.head ?? override.base ?? "HEAD"}`;
  }
  return `range:${override.base ?? ""}..${override.head ?? "HEAD"}`;
}

export function setActiveDiffScope(
  workspaceId: string,
  scope: "all" | "uncommitted" | "committed",
): void {
  if (scope === "all") {
    setDiffCompareOverride(workspaceId, { mode: "working_tree" });
  } else if (scope === "uncommitted") {
    setDiffCompareOverride(workspaceId, { mode: "unstaged" });
  } else {
    setDiffCompareOverride(workspaceId, { mode: "staged" });
  }
}

export function getDiffFocusTarget(workspaceId: string): DiffFocusTarget | null {
  return diffFocusTargetByWs()[workspaceId] ?? null;
}

export function setDiffFocusTarget(
  workspaceId: string,
  target: DiffFocusTarget | null,
): void {
  const next = { ...diffFocusTargetByWs() };
  if (target === null) {
    delete next[workspaceId];
  } else {
    next[workspaceId] = {
      ...target,
      path: normalizeRelPath(target.path),
    };
  }
  diffFocusTargetByWs.set(next);
}

export function getEditorJumpTarget(workspaceId: string): EditorJumpTarget | null {
  return editorJumpTargetByWs()[workspaceId] ?? null;
}

export function setEditorJumpTarget(
  workspaceId: string,
  target: EditorJumpTarget | null,
): void {
  const next = { ...editorJumpTargetByWs() };
  if (target === null) {
    delete next[workspaceId];
  } else {
    next[workspaceId] = {
      ...target,
      path: normalizeRelPath(target.path),
    };
  }
  editorJumpTargetByWs.set(next);
}

export function getEditorDirtyPaths(workspaceId: string): readonly string[] {
  return editorDirtyPathsByWs()[workspaceId] ?? [];
}

export function setEditorDirty(
  workspaceId: string,
  relPath: string,
  dirty: boolean,
): void {
  const normPath = normalizeRelPath(relPath);
  if (!normPath) return;
  const current = editorDirtyPathsByWs();
  const prev = current[workspaceId] ?? [];
  const nextPaths = dirty
    ? prev.includes(normPath)
      ? prev
      : [...prev, normPath].sort()
    : prev.filter((p) => p !== normPath);
  const next = { ...current };
  if (nextPaths.length === 0) {
    delete next[workspaceId];
  } else {
    next[workspaceId] = nextPaths;
  }
  editorDirtyPathsByWs.set(next);
}

export function getComposerDraft(workspaceId: string): WorkspaceComposerDraft {
  return composerDraftByWs()[workspaceId] ?? EMPTY_COMPOSER_DRAFT;
}

export function setComposerDraftText(workspaceId: string, text: string): void {
  const current = composerDraftByWs();
  const prev = current[workspaceId] ?? EMPTY_COMPOSER_DRAFT;
  composerDraftByWs.set({
    ...current,
    [workspaceId]: { ...prev, text },
  });
}

export function addComposerAttachment(
  workspaceId: string,
  attachment: ComposerDraftAttachment,
): void {
  const current = composerDraftByWs();
  const prev = current[workspaceId] ?? EMPTY_COMPOSER_DRAFT;
  if (prev.attachments.some((a) => a.id === attachment.id)) return;
  composerDraftByWs.set({
    ...current,
    [workspaceId]: {
      ...prev,
      attachments: [...prev.attachments, attachment],
    },
  });
}

export function removeComposerAttachment(
  workspaceId: string,
  attachmentId: string,
): void {
  const current = composerDraftByWs();
  const prev = current[workspaceId];
  if (!prev) return;
  composerDraftByWs.set({
    ...current,
    [workspaceId]: {
      ...prev,
      attachments: prev.attachments.filter((a) => a.id !== attachmentId),
    },
  });
}

export function clearComposerDraft(workspaceId: string): void {
  const next = { ...composerDraftByWs() };
  delete next[workspaceId];
  composerDraftByWs.set(next);
}

export function getExplorerTreeState(workspaceId: string): ExplorerTreeState {
  return explorerTreeByWs()[workspaceId] ?? EMPTY_EXPLORER_STATE;
}

export function setExplorerExpanded(
  workspaceId: string,
  relPath: string,
  expanded: boolean,
): void {
  const norm = normalizeRelPath(relPath);
  const current = explorerTreeByWs();
  const prev = current[workspaceId] ?? EMPTY_EXPLORER_STATE;
  const set = new Set(prev.expandedPaths);
  if (expanded) {
    set.add(norm);
  } else {
    set.delete(norm);
  }
  explorerTreeByWs.set({
    ...current,
    [workspaceId]: { ...prev, expandedPaths: Array.from(set).sort() },
  });
}

export function toggleExplorerExpanded(workspaceId: string, relPath: string): void {
  const norm = normalizeRelPath(relPath);
  const prev = getExplorerTreeState(workspaceId);
  setExplorerExpanded(workspaceId, norm, !prev.expandedPaths.includes(norm));
}

export function setExplorerSelectedPath(
  workspaceId: string,
  relPath: string | null,
): void {
  const current = explorerTreeByWs();
  const prev = current[workspaceId] ?? EMPTY_EXPLORER_STATE;
  explorerTreeByWs.set({
    ...current,
    [workspaceId]: {
      ...prev,
      selectedPath: relPath === null ? null : normalizeRelPath(relPath),
    },
  });
}

export function setExplorerFilterQuery(workspaceId: string, query: string): void {
  const current = explorerTreeByWs();
  const prev = current[workspaceId] ?? EMPTY_EXPLORER_STATE;
  explorerTreeByWs.set({
    ...current,
    [workspaceId]: { ...prev, filterQuery: query },
  });
}

/** Sets deterministic Files-tree ordering for one workspace. */
export function setExplorerSortMode(
  workspaceId: string,
  sortMode: ExplorerTreeState["sortMode"],
): void {
  const current = explorerTreeByWs();
  const prev = current[workspaceId] ?? EMPTY_EXPLORER_STATE;
  explorerTreeByWs.set({ ...current, [workspaceId]: { ...prev, sortMode } });
}

/** Shows or hides dot-prefixed entries for one workspace. */
export function setExplorerShowHidden(workspaceId: string, showHidden: boolean): void {
  const current = explorerTreeByWs();
  const prev = current[workspaceId] ?? EMPTY_EXPLORER_STATE;
  explorerTreeByWs.set({ ...current, [workspaceId]: { ...prev, showHidden } });
}

export function getWorkspaceTabs(workspaceId: string): readonly WorkspaceTabEntry[] {
  return openTabsByWs()[workspaceId] ?? [];
}

/**
 * Opens or focuses a **Tab** inside `workspaceId`.
 * Non-pinned preview tabs replace any existing unpinned preview tab without
 * disturbing pinned tabs; opening an existing `id` activates (and optionally pins) it.
 */
export function openWorkspaceTab(
  workspaceId: string,
  tab: Omit<WorkspaceTabEntry, "active">,
): void {
  const current = openTabsByWs();
  const prev = current[workspaceId] ?? [];
  const existingIdx = prev.findIndex((t) => t.id === tab.id);
  let next: WorkspaceTabEntry[];
  if (existingIdx >= 0) {
    next = prev.map((t, idx) =>
      idx === existingIdx
        ? { ...t, ...tab, pinned: t.pinned || tab.pinned, active: true }
        : { ...t, active: false },
    );
  } else if (!tab.pinned) {
    const previewIdx = prev.findIndex((t) => !t.pinned);
    if (previewIdx >= 0) {
      next = prev.map((t, idx) =>
        idx === previewIdx ? { ...tab, active: true } : { ...t, active: false },
      );
    } else {
      next = [...prev.map((t) => ({ ...t, active: false })), { ...tab, active: true }];
    }
  } else {
    next = [...prev.map((t) => ({ ...t, active: false })), { ...tab, active: true }];
  }
  openTabsByWs.set({ ...current, [workspaceId]: next });
}

export function pinWorkspaceTab(workspaceId: string, tabId: string): void {
  const current = openTabsByWs();
  const prev = current[workspaceId];
  if (!prev) return;
  openTabsByWs.set({
    ...current,
    [workspaceId]: prev.map((t) => (t.id === tabId ? { ...t, pinned: true } : t)),
  });
}

export function setActiveWorkspaceTab(workspaceId: string, tabId: string): void {
  const current = openTabsByWs();
  const prev = current[workspaceId];
  if (!prev || !prev.some((t) => t.id === tabId)) return;
  openTabsByWs.set({
    ...current,
    [workspaceId]: prev.map((t) => ({ ...t, active: t.id === tabId })),
  });
}

export function closeWorkspaceTab(workspaceId: string, tabId: string): void {
  const current = openTabsByWs();
  const prev = current[workspaceId];
  if (!prev) return;
  const idx = prev.findIndex((t) => t.id === tabId);
  if (idx < 0) return;
  const wasActive = prev[idx].active;
  const filtered = prev.filter((t) => t.id !== tabId);
  const next =
    wasActive && filtered.length > 0
      ? filtered.map((t, i) => ({ ...t, active: i === Math.max(0, idx - 1) }))
      : filtered;
  openTabsByWs.set({ ...current, [workspaceId]: next });
}

/** Removes all **Workspace-owned state** for one archived/deleted workspace. */
export function clearWorkspaceOwnedState(workspaceId: string): void {
  batch(() => {
    clearReviewDrafts(workspaceId);
    setDiffCompareOverride(workspaceId, null);
    setDiffFocusTarget(workspaceId, null);
    setEditorJumpTarget(workspaceId, null);
    clearComposerDraft(workspaceId);
    const ex = { ...explorerTreeByWs() };
    delete ex[workspaceId];
    explorerTreeByWs.set(ex);
    const tabs = { ...openTabsByWs() };
    delete tabs[workspaceId];
    openTabsByWs.set(tabs);
    const dirty = { ...editorDirtyPathsByWs() };
    delete dirty[workspaceId];
    editorDirtyPathsByWs.set(dirty);
  });
}

/** Resets every directory-backed and workspace-owned map (for clean test isolation). */
export function resetCodeWorkflowStore(): void {
  batch(() => {
    gitStatusByDir.set({});
    gitDiffsByDir.set({});
    changeRequestsByDir.set({});
    filePreviewsByDir.set({});
    dirListingsByDir.set({});
    reviewDraftsByWs.set({});
    diffCompareOverrideByWs.set({});
    diffFocusTargetByWs.set({});
    editorJumpTargetByWs.set({});
    editorDirtyPathsByWs.set({});
    composerDraftByWs.set({});
    explorerTreeByWs.set({});
    openTabsByWs.set({});
  });
}

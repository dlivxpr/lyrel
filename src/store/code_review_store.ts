/**
 * Single-owner store for **Workspace-owned** code review state keyed strictly
 * by `workspaceId`: inline review draft comments, diff compare baseline override,
 * diff/editor navigation targets, **Explorer sidebar** tree state, and the
 * per-workspace review attachment mirror used for handoff deduplication.
 *
 * NOTE: `reviewAttachmentMirrorByWs` (formerly `composerDraftByWs`) is distinct
 * from the authoritative `draftStore` (keyed by `(workspaceId, agentId|draftId)`);
 * it preserves its exact write and deduplication semantics here.
 *
 * All internal signals remain private.
 */
import { batch, signal } from "nsh";
import { DEFAULT_DIFF_COMPARE_KEY } from "./repository_surface_store";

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

export interface ReviewAttachmentMirrorEntry {
  readonly id: string;
  readonly kind: string;
  readonly label: string;
  readonly payload: unknown;
}

export interface WorkspaceReviewAttachmentMirror {
  readonly text: string;
  readonly attachments: readonly ReviewAttachmentMirrorEntry[];
}

export interface ExplorerTreeState {
  readonly expandedPaths: readonly string[];
  readonly selectedPath: string | null;
  readonly filterQuery: string;
  readonly sortMode: "name" | "modified" | "size";
  readonly showHidden: boolean;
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

const EMPTY_REVIEW_ATTACHMENT_MIRROR: WorkspaceReviewAttachmentMirror = {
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

// ── Private Workspace-owned signals: keyed strictly by `workspaceId` ─────────

const reviewDraftsByWs = signal<Record<string, ReviewDraftComment[]>>({});
const diffCompareOverrideByWs = signal<Record<string, DiffCompareOverride | null>>({});
const reviewAttachmentMirrorByWs = signal<
  Record<string, WorkspaceReviewAttachmentMirror>
>({});
const explorerTreeByWs = signal<Record<string, ExplorerTreeState>>({});
const diffFocusTargetByWs = signal<Record<string, DiffFocusTarget | null>>({});
const editorJumpTargetByWs = signal<Record<string, EditorJumpTarget | null>>({});

function normalizeRelPath(relPath: string): string {
  return relPath
    .trim()
    .replace(/\\/g, "/")
    .replace(/^(?:\.\/)+/, "")
    .replace(/^\/+/, "");
}

// ── Review draft comments ────────────────────────────────────────────────────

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

// ── Diff compare override & navigation targets ───────────────────────────────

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
    return DEFAULT_DIFF_COMPARE_KEY;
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

// ── Review attachment mirror (per-workspace dedupe cache for handoff) ────────

export function getReviewAttachmentMirror(
  workspaceId: string,
): WorkspaceReviewAttachmentMirror {
  return reviewAttachmentMirrorByWs()[workspaceId] ?? EMPTY_REVIEW_ATTACHMENT_MIRROR;
}

export function setReviewAttachmentMirrorText(
  workspaceId: string,
  text: string,
): void {
  const current = reviewAttachmentMirrorByWs();
  const prev = current[workspaceId] ?? EMPTY_REVIEW_ATTACHMENT_MIRROR;
  reviewAttachmentMirrorByWs.set({
    ...current,
    [workspaceId]: { ...prev, text },
  });
}

export function addReviewAttachmentMirrorEntry(
  workspaceId: string,
  attachment: ReviewAttachmentMirrorEntry,
): void {
  const current = reviewAttachmentMirrorByWs();
  const prev = current[workspaceId] ?? EMPTY_REVIEW_ATTACHMENT_MIRROR;
  if (prev.attachments.some((a) => a.id === attachment.id)) return;
  reviewAttachmentMirrorByWs.set({
    ...current,
    [workspaceId]: {
      ...prev,
      attachments: [...prev.attachments, attachment],
    },
  });
}

export function removeReviewAttachmentMirrorEntry(
  workspaceId: string,
  attachmentId: string,
): void {
  const current = reviewAttachmentMirrorByWs();
  const prev = current[workspaceId];
  if (!prev) return;
  reviewAttachmentMirrorByWs.set({
    ...current,
    [workspaceId]: {
      ...prev,
      attachments: prev.attachments.filter((a) => a.id !== attachmentId),
    },
  });
}

export function clearReviewAttachmentMirror(workspaceId: string): void {
  const next = { ...reviewAttachmentMirrorByWs() };
  delete next[workspaceId];
  reviewAttachmentMirrorByWs.set(next);
}

// ── Explorer sidebar tree state ──────────────────────────────────────────────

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

/** Removes all code-review & explorer workspace-owned state for one workspace. */
export function clearCodeReviewState(workspaceId: string): void {
  batch(() => {
    clearReviewDrafts(workspaceId);
    setDiffCompareOverride(workspaceId, null);
    setDiffFocusTarget(workspaceId, null);
    setEditorJumpTarget(workspaceId, null);
    clearReviewAttachmentMirror(workspaceId);
    const ex = { ...explorerTreeByWs() };
    delete ex[workspaceId];
    explorerTreeByWs.set(ex);
  });
}

/** Resets every code-review & explorer map (for clean test isolation). */
export function resetCodeReviewStore(): void {
  batch(() => {
    reviewDraftsByWs.set({});
    diffCompareOverrideByWs.set({});
    diffFocusTargetByWs.set({});
    editorJumpTargetByWs.set({});
    reviewAttachmentMirrorByWs.set({});
    explorerTreeByWs.set({});
  });
}

/**
 * Single-owner store for editor file sub-tabs (`openTabsByWs`, distinct from
 * DockArea primary tabs in `workspace_tabs_store.ts`), dirty path tracking,
 * cross-unmount unsaved draft buffers, and active editor save scheduling.
 */
import { batch, signal } from "nsh";

export interface WorkspaceTabEntry {
  readonly id: string;
  readonly kind: "agent" | "terminal" | "file" | "diff" | "forge" | "browser" | "plugin";
  readonly title: string;
  readonly path?: string;
  readonly pinned: boolean;
  readonly active: boolean;
}

export interface PreservedEditorDraft {
  readonly draftContent: string;
  readonly diskContent: string;
  readonly revision: string;
  readonly modifiedAt: string;
}

export interface EditorSaveHandler {
  isFocused: () => boolean;
  save: () => Promise<boolean>;
}

const openTabsByWs = signal<Record<string, WorkspaceTabEntry[]>>({});
const editorDirtyPathsByWs = signal<Record<string, readonly string[]>>({});
const preservedDraftsByKey = new Map<string, PreservedEditorDraft>();
const activeEditorSaveHandlers = new Set<EditorSaveHandler>();

function normalizeRelPath(relPath: string): string {
  return relPath
    .trim()
    .replace(/\\/g, "/")
    .replace(/^(?:\.\/)+/, "")
    .replace(/^\/+/, "");
}

function preservedDraftKey(workspaceId: string, relPath: string): string {
  return `${workspaceId}:${normalizeRelPath(relPath)}`;
}

// ── Dirty path tracking ──────────────────────────────────────────────────────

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

// ── Editor file sub-tabs (`openTabsByWs`) ────────────────────────────────────

export function getWorkspaceTabs(workspaceId: string): readonly WorkspaceTabEntry[] {
  return openTabsByWs()[workspaceId] ?? [];
}

/**
 * Opens or focuses an editor file sub-tab inside `workspaceId`.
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

// ── Cross-unmount unsaved draft buffers ──────────────────────────────────────

export function getPreservedEditorDraft(
  workspaceId: string,
  relPath: string,
): PreservedEditorDraft | undefined {
  const norm = normalizeRelPath(relPath);
  if (!norm) return undefined;
  return preservedDraftsByKey.get(preservedDraftKey(workspaceId, norm));
}

export function setPreservedEditorDraft(
  workspaceId: string,
  relPath: string,
  draft: PreservedEditorDraft,
): void {
  const norm = normalizeRelPath(relPath);
  if (!norm) return;
  preservedDraftsByKey.set(preservedDraftKey(workspaceId, norm), draft);
}

/** Drops any unsaved draft snapshot cached for a closed or discarded file tab. */
export function clearPreservedEditorDraft(workspaceId: string, relPath: string): void {
  const norm = normalizeRelPath(relPath);
  if (!norm) return;
  preservedDraftsByKey.delete(preservedDraftKey(workspaceId, norm));
}

// ── Active editor save scheduling ────────────────────────────────────────────

/** Registers an `EditorPanel` save handler and returns its unregister callback. */
export function registerActiveEditorSaveHandler(
  handler: EditorSaveHandler,
): () => void {
  activeEditorSaveHandlers.add(handler);
  return () => {
    activeEditorSaveHandlers.delete(handler);
  };
}

/**
 * Saves the active dirty buffer in the most recently focused (or active) `EditorPanel`, if any.
 * Used by shell-level `COMMAND_IDS.editorSave` (`mod+s`) when focus is outside the editor.
 */
export async function requestActiveEditorSave(): Promise<boolean> {
  const handlers = Array.from(activeEditorSaveHandlers);
  for (let i = handlers.length - 1; i >= 0; i -= 1) {
    if (handlers[i].isFocused() && (await handlers[i].save())) {
      return true;
    }
  }
  for (let i = handlers.length - 1; i >= 0; i -= 1) {
    if (await handlers[i].save()) {
      return true;
    }
  }
  return false;
}

/** Removes all editor file sub-tab, dirty path, and draft buffer state for one workspace. */
export function clearEditorWorkspaceState(workspaceId: string): void {
  batch(() => {
    const tabs = { ...openTabsByWs() };
    delete tabs[workspaceId];
    openTabsByWs.set(tabs);
    const dirty = { ...editorDirtyPathsByWs() };
    delete dirty[workspaceId];
    editorDirtyPathsByWs.set(dirty);
  });
  const prefix = `${workspaceId}:`;
  for (const key of preservedDraftsByKey.keys()) {
    if (key.startsWith(prefix)) {
      preservedDraftsByKey.delete(key);
    }
  }
}

/** Resets every editor sub-tab, dirty path, and draft buffer map (for clean test isolation). */
export function resetEditorBuffersStore(): void {
  batch(() => {
    openTabsByWs.set({});
    editorDirtyPathsByWs.set({});
  });
  preservedDraftsByKey.clear();
  activeEditorSaveHandlers.clear();
}

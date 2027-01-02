/**
 * Pure state transitions & optimistic-lock helpers for **Stale-write conflict**
 * detection, compare diff toggle, reload-from-disk, and overwrite-and-save.
 */
import { applyLineSeparator, detectLineSeparator, type LineSeparator } from "./file_routing";

export interface StaleConflictState {
  readonly diskContent: string;
  readonly diskRevision: string;
  readonly diskModifiedAt: string;
  readonly deleted: boolean;
  readonly compareOpen: boolean;
}

export interface StaleWriteBufferFields {
  readonly diskContent: string;
  readonly draftContent: string;
  readonly lineSeparator: LineSeparator;
  readonly revision: string;
  readonly modifiedAt: string;
  readonly dirty: boolean;
  readonly conflict: StaleConflictState | null;
  readonly saveError: string | null;
  readonly notice: string | null;
}

/**
 * Resolves the expected `(expectedModifiedAt, expectedRevision)` concurrency
 * guard for `fsFileWrite`, using disk conflict metadata when overwriting.
 */
export function resolveExpectedVersionForSave(
  buf: Pick<StaleWriteBufferFields, "modifiedAt" | "revision" | "conflict">,
  overwriteFromConflict: boolean,
): { expectedModifiedAt: string; expectedRevision: string | null } {
  const overwrite = Boolean(overwriteFromConflict && buf.conflict);
  if (overwrite) {
    return {
      expectedModifiedAt: buf.conflict?.deleted ? "" : (buf.conflict?.diskModifiedAt ?? ""),
      expectedRevision: buf.conflict?.deleted ? null : (buf.conflict?.diskRevision || null),
    };
  }
  return {
    expectedModifiedAt: buf.modifiedAt,
    expectedRevision: buf.revision || null,
  };
}

/** Creates or updates a stale-write conflict snapshot when disk changed under a dirty buffer. */
export function buildStaleConflictState(
  prev: StaleConflictState | null,
  disk: {
    readonly content: string;
    readonly revision: string;
    readonly modifiedAt: string;
    readonly deleted: boolean;
  },
): StaleConflictState {
  return {
    diskContent: disk.content,
    diskRevision: disk.revision,
    diskModifiedAt: disk.modifiedAt,
    deleted: disk.deleted,
    compareOpen: prev?.compareOpen ?? false,
  };
}

/** Toggles whether the inline split diff comparison is expanded inside the stale banner. */
export function toggleStaleConflictCompare(
  conflict: StaleConflictState | null,
): StaleConflictState | null {
  if (!conflict) return null;
  return {
    ...conflict,
    compareOpen: !conflict.compareOpen,
  };
}

/** Applies a reload-from-disk resolution onto a buffer holding a stale-write conflict. */
export function applyReloadDiskResolution<T extends StaleWriteBufferFields>(
  prev: T,
  notice: string,
): T {
  if (!prev.conflict) return prev;
  return {
    ...prev,
    draftContent: prev.conflict.diskContent,
    diskContent: prev.conflict.diskContent,
    lineSeparator: detectLineSeparator(prev.conflict.diskContent),
    revision: prev.conflict.diskRevision,
    modifiedAt: prev.conflict.diskModifiedAt,
    dirty: false,
    conflict: null,
    saveError: null,
    notice,
  };
}

/** Computes whether local edits diverged during an in-flight save request. */
export function isStillDirtyAfterSave(
  latestDraft: string,
  lineSeparator: LineSeparator,
  savedContent: string,
): boolean {
  return applyLineSeparator(latestDraft, lineSeparator) !== savedContent;
}

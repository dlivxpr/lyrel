/**
 * **Git merge conflict** block navigation & Composer handoff helpers for [`EditorPanel`].
 */
import {
  buildMergeConflictAttachment,
  findMergeConflicts,
  type MergeConflictBlock,
} from "./file_routing";
import type { ReviewAttachmentMirrorEntry } from "../store/code_review_store";

/** Computes the wrapped conflict block index for prev/next navigation. */
export function wrapConflictIndex(targetIndex: number, count: number): number {
  if (count <= 0) return 0;
  return ((targetIndex % count) + count) % count;
}

/** Returns merge conflict blocks only for editable text/markdown preview routes. */
export function detectActiveBufferConflicts(
  route: string,
  draftContent: string,
): readonly MergeConflictBlock[] {
  if (route !== "text" && route !== "markdown") return [];
  return findMergeConflicts(draftContent);
}

/** Resolves the target jump location for a merge conflict block index. */
export function resolveConflictJumpTarget(
  blocks: readonly MergeConflictBlock[],
  targetIndex: number,
): { index: number; line: number } | null {
  if (blocks.length === 0) return null;
  const index = wrapConflictIndex(targetIndex, blocks.length);
  return {
    index,
    line: blocks[index].startLine,
  };
}

/** Builds a review attachment payload packaging active merge conflict blocks for the Composer. */
export function buildActiveConflictAttachment(
  path: string,
  blocks: readonly MergeConflictBlock[],
): ReviewAttachmentMirrorEntry | null {
  if (blocks.length === 0) return null;
  return buildMergeConflictAttachment(path, blocks);
}

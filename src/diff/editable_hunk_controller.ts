/**
 * Controller for editable two-text diffs (`oldValue`/`newValue`) and per-hunk
 * revert/accept decisions inside [`DiffReviewPanel`].
 */
import { linkedSignal } from "nsh";
import type { DiffChange, DiffHunk, DiffViewRef } from "../ui";

export interface EditableHunkControllerOptions {
  readonly getRevisionKey: () => string;
  readonly getInitialOld: () => string | null;
  readonly getInitialNew: () => string | null;
  readonly hasSnapshot: () => boolean;
  readonly getDiffRef: () => DiffViewRef | undefined;
  readonly getActiveFilePath: () => string;
  readonly onChange?: (change: DiffChange) => void;
  readonly onRevertHunk?: (hunk: DiffHunk, filePath: string) => void;
  readonly onAcceptHunk?: (hunk: DiffHunk, filePath: string) => void;
}

export function createEditableHunkController(options: EditableHunkControllerOptions) {
  const localOld = linkedSignal<string | null>(() => options.getInitialOld());
  const localNew = linkedSignal<string | null>(() => options.getInitialNew());
  const hunkDecisions = linkedSignal<Record<string, "reverted" | "accepted">>(() => {
    void options.getRevisionKey();
    return {};
  });

  const isTwoTextMode = (): boolean =>
    (localOld() !== null || localNew() !== null) && !options.hasSnapshot();

  const handleRevertHunk = (hunk: DiffHunk) => {
    hunkDecisions.update((prev) => ({ ...prev, [String(hunk.index)]: "reverted" }));
    options.getDiffRef()?.revertHunk(hunk.index);
    options.onRevertHunk?.(hunk, options.getActiveFilePath());
  };

  const handleAcceptHunk = (hunk: DiffHunk) => {
    hunkDecisions.update((prev) => ({ ...prev, [String(hunk.index)]: "accepted" }));
    options.getDiffRef()?.acceptHunk(hunk.index);
    options.onAcceptHunk?.(hunk, options.getActiveFilePath());
  };

  const handleDiffChange = (change: DiffChange) => {
    if (isTwoTextMode()) {
      localOld.set(change.oldValue);
      localNew.set(change.newValue);
    }
    options.onChange?.(change);
  };

  return {
    localOld,
    localNew,
    hunkDecisions,
    isTwoTextMode,
    handleRevertHunk,
    handleAcceptHunk,
    handleDiffChange,
  };
}

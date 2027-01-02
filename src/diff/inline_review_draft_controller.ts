/**
 * Controller for per-`workspaceId` inline review draft comment add/edit/delete
 * state, validation, and Composer packaging handoff inside [`DiffReviewPanel`].
 */
import { cleanup, keymap, linkedSignal } from "nsh";
import { t } from "nsh/i18n";
import {
  addReviewDraft,
  countReviewDraftsByFile,
  getReviewDrafts,
  removeReviewDraft,
  updateReviewDraft,
  type ReviewDraftComment,
} from "../store/code_review_store";
import type { DiffSide } from "../ui";
import { normalizeDiffPath } from "./diff_projection";
import {
  packageReviewDraftsToComposer,
  resolveReviewComposerTarget,
  type DiffComposerHandoff,
  type PackagedReviewBundle,
} from "./review_handoff";

export interface PendingAddDraft {
  readonly filePath: string;
  readonly side: DiffSide;
  readonly lineNumber: number;
  readonly annotationLine: number;
}

let reviewDraftSeq = 1;

function nextReviewDraftId(workspaceId: string): string {
  reviewDraftSeq += 1;
  return `rd_${workspaceId}_${Date.now()}_${reviewDraftSeq}`;
}

export interface InlineReviewDraftControllerOptions {
  readonly getWorkspaceId: () => string;
  readonly getAgentOrDraftId: () => string | undefined;
  readonly getDraftComposerId: () => string | undefined;
  readonly showNotice: (message: string) => void;
  readonly clearNotice: () => void;
  readonly onPackagedToComposer?: (bundle: PackagedReviewBundle) => void;
  readonly onSendToComposer?: (handoff: DiffComposerHandoff) => Promise<void> | void;
  readonly onDirectSendReview?: (bundle: PackagedReviewBundle) => Promise<void> | void;
}

export function createInlineReviewDraftController(
  options: InlineReviewDraftControllerOptions,
) {
  const reviewTarget = linkedSignal(() => options.getAgentOrDraftId()?.trim() ?? "");
  const pendingAdd = linkedSignal<PendingAddDraft | null>(() => {
    void options.getWorkspaceId();
    return null;
  });
  const addBody = linkedSignal(() => {
    void options.getWorkspaceId();
    return "";
  });
  const addError = linkedSignal<string | null>(() => {
    void options.getWorkspaceId();
    return null;
  });
  const editingDraftId = linkedSignal<string | null>(() => {
    void options.getWorkspaceId();
    return null;
  });
  const editBody = linkedSignal(() => {
    void options.getWorkspaceId();
    return "";
  });
  const editError = linkedSignal<string | null>(() => {
    void options.getWorkspaceId();
    return null;
  });
  const feedbackMenuOpen = linkedSignal(() => {
    void options.getWorkspaceId();
    return false;
  });

  let stopInlineReviewKeys: (() => void) | null = null;

  const clearInlineReviewKeys = () => {
    stopInlineReviewKeys?.();
    stopInlineReviewKeys = null;
  };

  const bindInlineReviewKeys = (onSave: () => void, onCancel: () => void) => {
    clearInlineReviewKeys();
    const stopSave = keymap.bind("mod+enter", onSave, { forFocus: true });
    const stopEsc = keymap.bind("escape", onCancel, { forFocus: true });
    stopInlineReviewKeys = () => {
      stopSave();
      stopEsc();
    };
  };

  cleanup(clearInlineReviewKeys);

  const workspaceDrafts = (): readonly ReviewDraftComment[] =>
    getReviewDrafts(options.getWorkspaceId());

  const draftCountsByFile = (): Readonly<Record<string, number>> =>
    countReviewDraftsByFile(options.getWorkspaceId());

  const findDraftById = (id: string): ReviewDraftComment | undefined =>
    getReviewDrafts(options.getWorkspaceId()).find((d) => d.id === id);

  const openAddDraftForLine = (
    filePath: string,
    side: DiffSide,
    lineNumber: number,
    annotationLine: number,
  ) => {
    pendingAdd.set({
      filePath: normalizeDiffPath(filePath),
      side,
      lineNumber: Math.max(1, lineNumber),
      annotationLine: Math.max(0, annotationLine),
    });
    addBody.set("");
    addError.set(null);
    editingDraftId.set(null);
  };

  const cancelAddComment = () => {
    pendingAdd.set(null);
    addBody.set("");
    addError.set(null);
  };

  const saveNewComment = () => {
    const pending = pendingAdd();
    if (!pending) return;
    const body = addBody().trim();
    if (!body) {
      addError.set(t("diffReview.commentRequiredError"));
      return;
    }
    const wsId = options.getWorkspaceId();
    const now = Date.now();
    addReviewDraft(wsId, {
      id: nextReviewDraftId(wsId),
      filePath: pending.filePath,
      side: pending.side,
      lineNumber: pending.lineNumber,
      body,
      createdAt: now,
      updatedAt: now,
    });
    pendingAdd.set(null);
    addBody.set("");
    addError.set(null);
    options.clearNotice();
  };

  const startEditComment = (draft: ReviewDraftComment) => {
    pendingAdd.set(null);
    editingDraftId.set(draft.id);
    editBody.set(draft.body);
    editError.set(null);
  };

  const cancelEditComment = () => {
    editingDraftId.set(null);
    editBody.set("");
    editError.set(null);
  };

  const saveEditedComment = () => {
    const id = editingDraftId();
    if (!id) return;
    const body = editBody().trim();
    if (!body) {
      editError.set(t("diffReview.commentRequiredError"));
      return;
    }
    updateReviewDraft(options.getWorkspaceId(), id, body);
    editingDraftId.set(null);
    editBody.set("");
    editError.set(null);
    options.showNotice(t("diffReview.commentUpdatedNotice"));
  };

  const deleteComment = (draftId: string) => {
    const wsId = options.getWorkspaceId();
    removeReviewDraft(wsId, draftId);
    if (editingDraftId() === draftId) {
      editingDraftId.set(null);
      editBody.set("");
      editError.set(null);
    }
    if (getReviewDrafts(wsId).length === 0) {
      feedbackMenuOpen.set(false);
    }
    options.showNotice(t("diffReview.commentDeletedNotice"));
  };

  const packageReviewBundle = (targetOverride?: string): {
    bundle: PackagedReviewBundle;
    targetId: string;
    isDraftTarget: boolean;
  } | null => {
    const wsId = options.getWorkspaceId();
    const count = getReviewDrafts(wsId).length;
    if (count === 0) return null;
    const explicitTarget = (targetOverride ?? reviewTarget()).trim();
    const targetId = resolveReviewComposerTarget(
      explicitTarget,
      options.getDraftComposerId(),
    );
    const bundle = packageReviewDraftsToComposer({
      workspaceId: wsId,
      agentOrDraftId: targetId,
      label: t("diffReview.packageAttachmentLabel", { count }),
    });
    if (!bundle) return null;
    return {
      bundle,
      targetId,
      isDraftTarget: !explicitTarget,
    };
  };

  const handlePackageToComposer = () => {
    const packed = packageReviewBundle();
    if (!packed) return;
    const { bundle, targetId, isDraftTarget } = packed;
    options.showNotice(
      t("diffReview.packagedNotice", {
        count: bundle.commentCount,
        files: bundle.fileCount,
      }),
    );
    options.onPackagedToComposer?.(bundle);
    void options.onSendToComposer?.({
      kind: "review_comments",
      workspaceId: options.getWorkspaceId(),
      targetId,
      isDraftTarget,
      markdown: bundle.markdown,
      attachment: bundle.attachment,
      draftAttachment: bundle.draftAttachment,
    });
  };

  const handleDirectSend = async (targetOverride?: string) => {
    if (!options.onDirectSendReview) {
      options.showNotice(t("diffReview.directSendUnavailable"));
      return;
    }
    const packed = packageReviewBundle(targetOverride);
    if (!packed) return;
    const { bundle } = packed;
    try {
      await options.onDirectSendReview(bundle);
      options.showNotice(
        t("diffReview.directSentNotice", { count: bundle.commentCount }),
      );
    } catch (err) {
      options.showNotice(t("diffReview.directSendError", { error: String(err) }));
    }
  };

  return {
    reviewTarget,
    pendingAdd,
    addBody,
    addError,
    editingDraftId,
    editBody,
    editError,
    feedbackMenuOpen,
    bindInlineReviewKeys,
    clearInlineReviewKeys,
    workspaceDrafts,
    draftCountsByFile,
    findDraftById,
    openAddDraftForLine,
    cancelAddComment,
    saveNewComment,
    startEditComment,
    cancelEditComment,
    saveEditedComment,
    deleteComment,
    handlePackageToComposer,
    handleDirectSend,
  };
}

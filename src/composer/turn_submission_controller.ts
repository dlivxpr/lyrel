import { signal, type Signal } from "nsh";
import { t } from "nsh/i18n";
import type { createRichEditor, RichEditorRef, RichNodeJSON } from "../ui";

type RichEditorSession = ReturnType<typeof createRichEditor>;
import { toDaemonAttachments, type ComposerAttachment } from "./attachments";
import {
  normalizeDraftOptions,
  type DraftOptionSelection,
  type ProviderCatalogSnapshot,
} from "./draft_options";
import { draftStore } from "./draft_store";
import type { ComposerRecall } from "./recall";
import {
  docFromPlainText,
  EMPTY_RICH_DOC,
  extractPlainTextFromRichDoc,
} from "./rich_doc_codec";
import { resolveBuiltInClientSlashCommand } from "./suggestions";
import {
  buildRefillText,
  isSteerBlockedByPermission,
  parseSteerResponse,
  type QueueItemDto,
} from "./tracks";

export interface PendingSteerConfirm {
  readonly text: string;
  readonly attachments: Array<Record<string, unknown>>;
  readonly options: DraftOptionSelection;
}

export interface TurnSubmissionControllerDeps {
  getCurrentDraftKey(): string;
  isConnected(): boolean;
  isSending(): boolean;
  setSending(next: boolean): void;
  allowEmptySubmit(): boolean;
  getSession(): RichEditorSession;
  getActiveRef(): RichEditorRef | null;
  getAttachments(): readonly ComposerAttachment[];
  setAttachments(next: ComposerAttachment[]): void;
  getOptions(): DraftOptionSelection;
  setOptions(next: DraftOptionSelection): void;
  getCatalogs(): readonly ProviderCatalogSnapshot[];
  getPendingPermissionCount(): number;
  getRetractedSteerTexts(): readonly string[];
  activeSupportsSteer(): boolean;
  setDraftTextMirror(text: string): void;
  setActiveIdempotencyKey(key: string): void;
  setLastSendFailed(failed: boolean): void;
  setError(message: string | null): void;
  setNotice(message: string | null): void;
  setIgnoreNextProgrammaticErrorClear(flag: boolean): void;
  markLocalEdit(): void;
  clearLocalEdit(): void;
  flushDraftPersistence(): void;
  syncEnterCapturing(): void;
  focusEditor(): void;
  recall: ComposerRecall;
  tryExecutePluginSlashCommand(text: string): Promise<boolean>;
  onSend: (
    text: string,
    clientMessageId: string,
    attachments: Array<Record<string, unknown>>,
    options: DraftOptionSelection,
  ) => Promise<unknown>;
  onSteer?: (
    text: string,
    clientMessageId: string,
    attachments: Array<Record<string, unknown>>,
    options: DraftOptionSelection,
  ) => Promise<unknown>;
  onStop?: () => Promise<void>;
  onArchiveAgent?: () => Promise<void>;
  onReplaceWithDraft?: (selection: DraftOptionSelection) => Promise<void>;
  onDismissRetractedSteers?: () => void;
  onRestoreQueueItem?: (item: QueueItemDto) => void;
}

export interface TurnSubmissionController {
  readonly pendingSteerConfirm: Signal<PendingSteerConfirm | null>;
  submitDraft(): Promise<void>;
  executeSteer(
    text: string,
    serializedAttachments: Array<Record<string, unknown>>,
    sel: DraftOptionSelection,
  ): Promise<void>;
  requestSteer(): Promise<void>;
  refillRetractedSteers(): Promise<void>;
  handleStop(): Promise<void>;
  restoreQueueItem(item: QueueItemDto): void;
}

/**
 * Coordinates turn submission, optimistic clear + idempotency-key rotation/rollback,
 * **Steer** injection with blocking-permission confirmation, retracted-steer refill,
 * stop requests, and queued-item restoration into the active composer draft.
 */
export function createTurnSubmissionController(
  deps: TurnSubmissionControllerDeps,
): TurnSubmissionController {
  const pendingSteerConfirm = signal<PendingSteerConfirm | null>(null);

  const resetEditorToEmpty = async () => {
    const activeRef = deps.getActiveRef();
    if (activeRef) {
      await activeRef.setDocJson(EMPTY_RICH_DOC);
    } else {
      deps.getSession().setContent(EMPTY_RICH_DOC, "json");
    }
  };

  const submitDraft = async () => {
    if (deps.isSending()) return;
    if (!deps.isConnected()) {
      deps.setError(t("composer.disconnected"));
      return;
    }

    const session = deps.getSession();
    const activeRef = deps.getActiveRef();
    const currentDraftKey = deps.getCurrentDraftKey();

    let text = "";
    let rawPrevText = "";
    let prevDoc: RichNodeJSON = docFromPlainText("");
    try {
      const doc = activeRef ? await activeRef.docJson() : session.getJSON();
      prevDoc = doc as RichNodeJSON;
      rawPrevText = extractPlainTextFromRichDoc(doc);
      text = rawPrevText.trim();
    } catch {
      rawPrevText = session.getText();
      text = rawPrevText.trim();
      prevDoc = docFromPlainText(rawPrevText) as RichNodeJSON;
    }

    const activeAttachments = deps.getAttachments();
    if (!text && activeAttachments.length === 0 && !deps.allowEmptySubmit()) {
      deps.setError(t("composer.emptyError"));
      return;
    }

    const builtInCmd = resolveBuiltInClientSlashCommand(text, activeAttachments.length > 0);
    if (builtInCmd === "clear") {
      deps.recall.reset();
      deps.markLocalEdit();
      draftStore.clearDraft(currentDraftKey);
      deps.flushDraftPersistence();
      deps.setAttachments([]);
      deps.setError(null);
      deps.setLastSendFailed(false);
      deps.setDraftTextMirror("");
      await resetEditorToEmpty();
      if (deps.onReplaceWithDraft) {
        await deps.onReplaceWithDraft(deps.getOptions());
        return;
      }
      deps.setNotice(t("composerControls.commandCleared"));
      return;
    }
    if (builtInCmd === "exit") {
      if (deps.onArchiveAgent) {
        deps.recall.reset();
        deps.markLocalEdit();
        draftStore.clearDraft(currentDraftKey);
        deps.flushDraftPersistence();
        deps.setDraftTextMirror("");
        await resetEditorToEmpty();
        await deps.onArchiveAgent();
        return;
      }
      deps.setNotice(t("composerControls.commandExitStandalone"));
      return;
    }
    if (builtInCmd === "help") {
      deps.setNotice(t("composerControls.commandHelp"));
      return;
    }

    if (await deps.tryExecutePluginSlashCommand(text)) {
      return;
    }

    deps.setSending(true);
    deps.syncEnterCapturing();
    deps.setError(null);
    deps.setNotice(null);

    const idempotencyKey = draftStore.beginSend(currentDraftKey);
    deps.setActiveIdempotencyKey(idempotencyKey);

    const prevAttachments = [...activeAttachments];
    // Clear editor immediately on submit; on failure restore `prevDoc` / `prevAttachments`
    // while retaining the same `idempotencyKey`.
    deps.setAttachments([]);
    deps.setDraftTextMirror("");
    await resetEditorToEmpty();

    try {
      const serializedAttachments = toDaemonAttachments(prevAttachments);
      const res = (await deps.onSend(
        text,
        idempotencyKey,
        serializedAttachments,
        deps.getOptions(),
      )) as {
        payload?: {
          status?: string;
          result?: { outOfBand?: { command?: string; message?: string } };
        };
      } | null;

      deps.recall.reset();
      deps.clearLocalEdit();
      const rotated = draftStore.confirmSent(currentDraftKey);
      deps.setActiveIdempotencyKey(rotated.idempotencyKey);
      deps.setLastSendFailed(false);
      deps.flushDraftPersistence();
      if (res?.payload?.status === "out_of_band") {
        const cmdLabel = res.payload.result?.outOfBand?.command ?? text;
        deps.setNotice(t("composerControls.commandHandled", { command: cmdLabel }));
      } else if (res?.payload?.status === "queued") {
        deps.setNotice(t("composerTracks.steerQueuedNotice"));
      }
    } catch (err) {
      const msg = String(err);
      draftStore.updateDraft(currentDraftKey, { text: rawPrevText, doc: prevDoc });
      draftStore.setAttachments(currentDraftKey, prevAttachments);
      draftStore.failSend(currentDraftKey, msg);
      deps.setLastSendFailed(true);
      deps.setAttachments(prevAttachments);
      deps.setDraftTextMirror(rawPrevText);
      deps.setIgnoreNextProgrammaticErrorClear(true);
      try {
        if (activeRef) {
          await activeRef.setDocJson(prevDoc);
        } else {
          session.setContent(prevDoc, "json");
        }
      } catch {
        const fallback = docFromPlainText(rawPrevText) as RichNodeJSON;
        if (activeRef) {
          await activeRef.setDocJson(fallback);
        } else {
          session.setContent(fallback, "json");
        }
      }
      setTimeout(() => {
        deps.setIgnoreNextProgrammaticErrorClear(false);
      }, 150);
      deps.flushDraftPersistence();
      deps.setError(t("composer.sendFailed", { error: msg }));
    } finally {
      deps.setSending(false);
      deps.syncEnterCapturing();
    }
  };

  const executeSteer = async (
    text: string,
    serializedAttachments: Array<Record<string, unknown>>,
    sel: DraftOptionSelection,
  ) => {
    if (!deps.onSteer || deps.isSending()) return;
    const currentDraftKey = deps.getCurrentDraftKey();
    deps.setSending(true);
    deps.syncEnterCapturing();
    deps.setError(null);
    deps.setNotice(null);
    pendingSteerConfirm.set(null);

    const idempotencyKey = draftStore.beginSend(currentDraftKey);
    deps.setActiveIdempotencyKey(idempotencyKey);

    try {
      const raw = await deps.onSteer(text, idempotencyKey, serializedAttachments, sel);
      const outcome = parseSteerResponse(raw);
      if (outcome.kind === "accepted") {
        deps.clearLocalEdit();
        const rotated = draftStore.confirmSent(currentDraftKey);
        deps.setActiveIdempotencyKey(rotated.idempotencyKey);
        deps.setLastSendFailed(false);
        deps.setAttachments([]);
        deps.flushDraftPersistence();
        await resetEditorToEmpty();
        deps.setNotice(
          outcome.deniedBlockingPermission
            ? t("composerTracks.steerAutoDeniedNotice")
            : t("composerTracks.steerAcceptedNotice"),
        );
      } else if (outcome.kind === "queued") {
        deps.clearLocalEdit();
        const rotated = draftStore.confirmSent(currentDraftKey);
        deps.setActiveIdempotencyKey(rotated.idempotencyKey);
        deps.setLastSendFailed(false);
        deps.setAttachments([]);
        deps.flushDraftPersistence();
        await resetEditorToEmpty();
        deps.setNotice(t("composerTracks.steerQueuedNotice"));
      } else if (outcome.kind === "unavailable" || outcome.kind === "failed") {
        draftStore.failSend(currentDraftKey, outcome.reason);
        deps.setLastSendFailed(true);
        deps.setError(t("composerTracks.steerFailedNotice", { error: outcome.reason }));
      }
    } catch (err) {
      const msg = String(err);
      draftStore.failSend(currentDraftKey, msg);
      deps.setLastSendFailed(true);
      deps.setError(t("composerTracks.steerFailedNotice", { error: msg }));
    } finally {
      deps.setSending(false);
      deps.syncEnterCapturing();
    }
  };

  const requestSteer = async () => {
    if (deps.isSending() || !deps.onSteer) return;
    if (!deps.isConnected()) {
      deps.setError(t("composer.disconnected"));
      return;
    }
    if (!deps.activeSupportsSteer()) {
      deps.setNotice(t("composerTracks.steerUnsupportedHint"));
      return;
    }

    const session = deps.getSession();
    const activeRef = deps.getActiveRef();
    let text = "";
    try {
      const doc = activeRef ? await activeRef.docJson() : session.getJSON();
      text = extractPlainTextFromRichDoc(doc).trim();
    } catch {
      text = session.getText().trim();
    }

    const activeAttachments = deps.getAttachments();
    if (!text && activeAttachments.length === 0) {
      deps.setError(t("composer.emptyError"));
      return;
    }

    const serializedAttachments = toDaemonAttachments(activeAttachments);
    const sel = deps.getOptions();

    if (isSteerBlockedByPermission(deps.getPendingPermissionCount())) {
      pendingSteerConfirm.set({
        text,
        attachments: serializedAttachments,
        options: sel,
      });
      return;
    }

    await executeSteer(text, serializedAttachments, sel);
  };

  const refillRetractedSteers = async () => {
    const texts = deps.getRetractedSteerTexts();
    const combined = buildRefillText(texts);
    if (!combined) {
      deps.onDismissRetractedSteers?.();
      return;
    }
    const session = deps.getSession();
    const activeRef = deps.getActiveRef();
    let existing = "";
    try {
      const doc = activeRef ? await activeRef.docJson() : session.getJSON();
      existing = extractPlainTextFromRichDoc(doc).trim();
    } catch {
      existing = session.getText().trim();
    }
    const merged = existing ? `${existing}\n\n${combined}` : combined;
    const nextDoc = docFromPlainText(merged);
    if (activeRef) {
      await activeRef.setDocJson(nextDoc);
    } else {
      session.setContent(nextDoc, "json");
    }
    deps.markLocalEdit();
    draftStore.updateDraft(deps.getCurrentDraftKey(), { text: merged, doc: nextDoc });
    deps.setDraftTextMirror(merged);
    deps.flushDraftPersistence();
    deps.onDismissRetractedSteers?.();
  };

  const handleStop = async () => {
    try {
      await deps.onStop?.();
    } catch (err) {
      deps.setError(String(err));
    }
  };

  const restoreQueueItem = (item: QueueItemDto) => {
    const currentDraftKey = deps.getCurrentDraftKey();
    const draft = item.draft;
    const text = draft?.text ?? item.text;
    const nextDoc = docFromPlainText(text);
    const activeRef = deps.getActiveRef();
    if (activeRef) {
      void activeRef.setDocJson(nextDoc);
    } else {
      deps.getSession().setContent(nextDoc, "json");
    }
    deps.markLocalEdit();
    deps.setDraftTextMirror(text);
    draftStore.updateDraft(currentDraftKey, { text, doc: nextDoc });
    if (draft?.attachments) {
      const nextAttachments = [...draft.attachments];
      deps.setAttachments(nextAttachments);
      draftStore.setAttachments(currentDraftKey, nextAttachments);
    }
    if (draft?.options) {
      const catalogs = deps.getCatalogs();
      const nextOptions =
        catalogs.length > 0
          ? normalizeDraftOptions(catalogs, draft.options)
          : draft.options;
      deps.setOptions(nextOptions);
      draftStore.setOptions(currentDraftKey, nextOptions);
    }
    deps.flushDraftPersistence();
    deps.focusEditor();
    deps.onRestoreQueueItem?.(item);
  };

  return {
    pendingSteerConfirm,
    submitDraft,
    executeSteer,
    requestSteer,
    refillRetractedSteers,
    handleStop,
    restoreQueueItem,
  };
}

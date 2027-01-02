import { t } from "nsh/i18n";
import type { SendBehavior } from "../store";
import { RichEditorPlugin, type createRichEditor } from "../ui";

type RichEditorSession = ReturnType<typeof createRichEditor>;
import {
  foldLongPasteToAttachment,
  shouldFoldLongPaste,
  type ComposerAttachment,
} from "./attachments";
import type { ComposerRecall } from "./recall";
import { extractClipboardPlainText } from "./rich_doc_codec";

export interface PasteFoldPluginDeps {
  getAttachments(): readonly ComposerAttachment[];
  setAttachments(next: ComposerAttachment[]): void;
  persistAttachments(next: ComposerAttachment[]): void;
  markLocalEdit(): void;
  setNotice(message: string): void;
}

/**
 * RichEditor plugin that folds long plain-text pastes into a `text_snippet` attachment chip.
 */
export function createPasteFoldPlugin(deps: PasteFoldPluginDeps): RichEditorPlugin {
  const plugin = new RichEditorPlugin("composer-paste-fold");
  plugin.handlePaste((_slice, clipboard) => {
    const pasted = extractClipboardPlainText(clipboard);
    if (pasted && shouldFoldLongPaste(pasted)) {
      deps.markLocalEdit();
      const chip = foldLongPasteToAttachment(pasted);
      const next = [...deps.getAttachments(), chip];
      deps.setAttachments(next);
      deps.persistAttachments(next);
      const lineCount =
        typeof chip.metadata?.lineCount === "number" ? chip.metadata.lineCount : 0;
      deps.setNotice(t("composerControls.attachmentFoldedNotice", { lines: lineCount }));
      return true;
    }
    return false;
  });
  return plugin;
}

export interface RecallPluginDeps {
  recall: ComposerRecall;
  getSession(): RichEditorSession;
  isDesktop(): boolean;
  isAnySuggestionOpen(): boolean;
  getSentMessages(): readonly string[];
  getCurrentDraftKey(): string;
  isDisposed(): boolean;
  setDraftTextProgrammatically(text: string): void;
  clearSlashPopup(): void;
  syncCapturing(): void;
}

/**
 * RichEditor plugin for Up/Down sent-message history recall.
 * Defers programmatic editor mutations via `queueMicrotask` with an unmount + draft-key
 * liveness guard (NSH 0.12 #7738: never synchronously mutate `RichEditor` inside `captureKeys`).
 */
export function createRecallPlugin(deps: RecallPluginDeps): RichEditorPlugin {
  const plugin = new RichEditorPlugin("composer-recall");
  plugin.captureKeys(["ArrowUp", "ArrowDown"], (key: string) => {
    if (!deps.isDesktop() || deps.isAnySuggestionOpen()) return false;
    const session = deps.getSession();
    const text = session.getText();
    const sel = session.selection;
    const anchorPos = typeof sel.anchor === "number" ? sel.anchor : 0;
    const headPos = typeof sel.head === "number" ? sel.head : anchorPos;
    let caretStart = text.length;
    let caretEnd = text.length;
    try {
      caretStart = session.textBetween(0, Math.min(anchorPos, headPos), "\n").length;
      caretEnd = session.textBetween(0, Math.max(anchorPos, headPos), "\n").length;
    } catch {
      // Fallback to end-of-text when selection offsets are mid-transition.
    }
    const next = deps.recall.handleKeyPress(
      {
        key,
        hasModifier: false,
        text,
        caretStart,
        caretEnd,
      },
      () => deps.getSentMessages(),
    );
    if (next === null) return false;
    // NSH 0.12 (#7738): defer programmatic editor updates out of plugin captureKeys hook.
    const targetDraftKey = deps.getCurrentDraftKey();
    queueMicrotask(() => {
      if (deps.isDisposed() || deps.getCurrentDraftKey() !== targetDraftKey) return;
      deps.setDraftTextProgrammatically(next);
      if (next.length === 0) {
        deps.clearSlashPopup();
      }
      deps.syncCapturing();
    });
    return true;
  });
  return plugin;
}

export interface EnterSendPluginDeps {
  isReadonly(): boolean;
  isDesktop(): boolean;
  isAnySuggestionOpen(): boolean;
  isRunning(): boolean;
  getPendingPermissionCount(): number;
  getSendShortcut(): "enter" | "mod-enter";
  getDefaultSendBehavior(): SendBehavior;
  canSteer(): boolean;
  onSubmitDraft(): void;
  onRequestSteer(): void;
}

/**
 * RichEditor plugin handling desktop `Enter` / `Mod+Enter` submission per user shortcut preference.
 * Automatically yields while mobile or when `@`/`/` suggestion pickers are open.
 */
export function createEnterSendPlugin(deps: EnterSendPluginDeps): RichEditorPlugin {
  const plugin = new RichEditorPlugin("composer-desktop-enter");
  plugin.captureKeys(["Enter", "Mod-Enter"], (evt?: unknown) => {
    if (deps.isReadonly() || !deps.isDesktop() || deps.isAnySuggestionOpen()) {
      return false;
    }
    const key =
      typeof evt === "string"
        ? evt
        : evt && typeof evt === "object" && "key" in evt
          ? String((evt as { key?: unknown }).key ?? "")
          : "";
    const lowerKey = key.toLowerCase();
    const shift =
      evt && typeof evt === "object" && "shiftKey" in evt
        ? Boolean((evt as { shiftKey?: unknown }).shiftKey)
        : lowerKey.includes("shift-") || lowerKey.includes("shift+");
    if (shift) {
      return false;
    }
    const mod =
      evt && typeof evt === "object" && "modKey" in evt
        ? Boolean((evt as { modKey?: unknown }).modKey)
        : lowerKey.includes("mod-") || lowerKey.includes("mod+");
    const pref = deps.getSendShortcut();
    if (pref === "mod-enter") {
      if (!mod) return false;
      deps.onSubmitDraft();
      return true;
    }
    // `enter` mode: Enter sends default behavior; Mod-Enter triggers alternate behavior while running.
    if (mod && deps.isRunning()) {
      const def = deps.getDefaultSendBehavior();
      const effectiveQueue =
        deps.getPendingPermissionCount() > 0 && def === "queue" ? "interrupt" : def;
      if (effectiveQueue === "queue" && deps.canSteer()) {
        deps.onRequestSteer();
        return true;
      }
    }
    deps.onSubmitDraft();
    return true;
  });
  return plugin;
}

/** Synchronizes `capturing` flags on the send and recall plugins without throwing when disposed. */
export function syncComposerPluginCapturing(deps: {
  enterSendPlugin: RichEditorPlugin;
  recallPlugin: RichEditorPlugin;
  recall: ComposerRecall;
  isDesktop: boolean;
  suggestionOpen: boolean;
  connected: boolean;
  sending: boolean;
  sentMessageCount: number;
  draftText: string;
}): void {
  try {
    deps.enterSendPlugin.capturing =
      deps.isDesktop && !deps.suggestionOpen && deps.connected && !deps.sending;
    deps.recallPlugin.capturing =
      deps.isDesktop &&
      !deps.suggestionOpen &&
      deps.sentMessageCount > 0 &&
      (deps.draftText.length === 0 || deps.recall.isShowing(deps.draftText));
  } catch {
    // Disposed plugin guard.
  }
}

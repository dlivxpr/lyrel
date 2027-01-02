import type { createRichEditor, RichEditorRef, RichNodeJSON } from "../ui";

type RichEditorSession = ReturnType<typeof createRichEditor>;
import type { DictationPromptContext } from "../voice";
import type { ComposerAttachment } from "./attachments";
import { extractMentionPathsFromDoc, extractPlainTextFromRichDoc } from "./rich_doc_codec";

export interface DictationContextDeps {
  getAttachments(): readonly ComposerAttachment[];
  getSession(): RichEditorSession;
  getWorkspaceLabel(): string | undefined;
  getWorkspaceId(): string | undefined;
  getCwd(): string | undefined;
  getDictationTerms(): readonly string[] | undefined;
}

/** Collects active attachment paths, `@mention` references, and workspace metadata for dictation prompts. */
export function buildDictationPromptContext(
  deps: DictationContextDeps,
): DictationPromptContext {
  const fileSet: string[] = [];
  for (const att of deps.getAttachments()) {
    if (att.storedPath) {
      fileSet.push(att.storedPath);
    } else if (att.label) {
      fileSet.push(att.label);
    }
  }
  try {
    for (const mention of extractMentionPathsFromDoc(deps.getSession().getJSON())) {
      fileSet.push(mention);
    }
  } catch {
    // Ignore transient doc read errors while composing.
  }
  return {
    workspaceLabel: deps.getWorkspaceLabel() ?? deps.getWorkspaceId(),
    workspacePath: deps.getCwd(),
    files: fileSet,
    terms: deps.getDictationTerms(),
  };
}

export interface DictationInsertionDeps {
  getSession(): RichEditorSession;
  getActiveRef(): RichEditorRef | null;
  markLocalEdit(): void;
  setDraftTextMirror(text: string): void;
  updateDraft(text: string, doc: RichNodeJSON): void;
  flushDraftPersistence(): void;
  clearError(): void;
}

/** Inserts finalized dictation text at the current cursor with smart surrounding whitespace. */
export function injectDictatedText(
  deps: DictationInsertionDeps,
  text: string,
): void {
  const trimmed = text.trim();
  if (!trimmed) return;
  const session = deps.getSession();
  let charBefore = "";
  let charAfter = "";
  try {
    const sel = session.selection;
    const anchor = typeof sel.anchor === "number" ? sel.anchor : 0;
    const head = typeof sel.head === "number" ? sel.head : anchor;
    const from = Math.min(anchor, head);
    const to = Math.max(anchor, head);
    const textBefore = from > 0 ? session.textBetween(0, from, "\n") : "";
    charBefore = textBefore.slice(-1);
    const afterSlice = session.textBetween(to, null, "\n");
    charAfter = afterSlice.slice(0, 1);
  } catch {
    // Fallback to raw insertion if selection offsets are mid-transition.
  }
  const needsLeading = charBefore.length > 0 && !/\s/.test(charBefore);
  const needsTrailing = charAfter.length > 0 && !/\s/.test(charAfter);
  const insertion = `${needsLeading ? " " : ""}${trimmed}${needsTrailing ? " " : ""}`;

  deps.markLocalEdit();
  const activeRef = deps.getActiveRef();
  if (activeRef) {
    activeRef.insertText(insertion);
    activeRef.focus();
  } else {
    session.insertContent(insertion, "text");
  }
  const doc = session.getJSON();
  const plain = extractPlainTextFromRichDoc(doc) || session.getText();
  deps.setDraftTextMirror(plain);
  deps.updateDraft(plain, doc);
  deps.flushDraftPersistence();
  deps.clearError();
}

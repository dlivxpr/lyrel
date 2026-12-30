export interface RecallKeyPressEvent {
  readonly key: string;
  readonly hasModifier: boolean;
  readonly text: string;
  readonly caretStart: number;
  readonly caretEnd: number;
}

interface RecalledMessage {
  readonly index: number;
  readonly text: string;
}

function isCaretOnFirstLine(text: string, caret: number): boolean {
  return !text.slice(0, caret).includes("\n");
}

function isCaretOnLastLine(text: string, caret: number): boolean {
  return !text.slice(caret).includes("\n");
}

/**
 * Walks messages already sent to an agent from an empty composer, matching a shell's
 * Up/Down history recall. A message stays recalled only while the composer still holds
 * its exact text; the first edit hands the arrows back to the caret.
 */
export class ComposerRecall {
  private recalled: RecalledMessage | null = null;

  /** True while the composer shows a recalled message the user has not edited. */
  isShowing(text: string): boolean {
    return this.recalled !== null && this.recalled.text === text;
  }

  /** Resets any active recall pointer (e.g. after sending or switching drafts). */
  reset(): void {
    this.recalled = null;
  }

  /**
   * Returns the text the composer should show for this key press, or `null` to
   * leave the key to the input. `readSentMessages` is newest-first and is only
   * read for keys recall acts on.
   */
  handleKeyPress(
    event: RecallKeyPressEvent,
    readSentMessages: () => readonly string[],
  ): string | null {
    if (event.key !== "ArrowUp" && event.key !== "ArrowDown") return null;
    if (event.hasModifier) return null;
    if (event.caretStart !== event.caretEnd) return null;

    const { text, caretStart } = event;
    const recalled = this.isShowing(text) ? this.recalled : null;
    if (!recalled) {
      this.recalled = null;
      if (event.key !== "ArrowUp" || text.length > 0) return null;
      return this.show(readSentMessages(), 0);
    }

    if (event.key === "ArrowUp") {
      if (!isCaretOnFirstLine(text, caretStart)) return null;
      return this.show(readSentMessages(), recalled.index + 1);
    }
    if (!isCaretOnLastLine(text, caretStart)) return null;
    if (recalled.index === 0) {
      this.recalled = null;
      return "";
    }
    return this.show(readSentMessages(), recalled.index - 1);
  }

  private show(messages: readonly string[], index: number): string | null {
    const text = messages[index];
    if (text === undefined) return null;
    this.recalled = { index, text };
    return text;
  }
}

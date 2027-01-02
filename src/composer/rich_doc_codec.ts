import type { RichNodeJSON } from "../ui";

/** Canonical empty ProseMirror document used to initialize or clear the composer editor. */
export const EMPTY_RICH_DOC: RichNodeJSON = {
  type: "doc",
  content: [{ type: "paragraph" }],
};

interface RichNodeLike {
  type?: string;
  text?: string;
  attrs?: Record<string, unknown>;
  content?: RichNodeLike[];
}

/**
 * Extracts plain text from a ProseMirror JSON document returned by `RichEditor.docJson()`.
 */
export function extractPlainTextFromRichDoc(doc: unknown): string {
  if (!doc || typeof doc !== "object") return "";
  const root = doc as RichNodeLike;
  if (!Array.isArray(root.content)) return "";

  const lines: string[] = [];
  for (const block of root.content) {
    lines.push(extractInlineText(block));
  }
  return lines.join("\n").replace(/\s+$/, "");
}

function extractInlineText(node: RichNodeLike): string {
  if (node.type === "text") {
    return typeof node.text === "string" ? node.text : "";
  }
  if (node.type === "hardBreak") {
    return "\n";
  }
  if (node.type === "mention") {
    const attrs = node.attrs && typeof node.attrs === "object" ? node.attrs : null;
    const rawId = typeof attrs?.id === "string" ? attrs.id.trim() : "";
    const rawLabel = typeof attrs?.label === "string" ? attrs.label.trim() : "";
    const raw = (rawId || rawLabel)
      .replace(/\\/g, "/")
      .replace(/^(?:\.\/)+/, "");
    if (!raw) return "";
    return raw.startsWith("@") ? raw : `@${raw}`;
  }
  if (!Array.isArray(node.content)) return "";
  let out = "";
  for (const child of node.content) {
    out += extractInlineText(child);
  }
  return out;
}

/** Converts a plain text string into a paragraph-per-line ProseMirror document. */
export function docFromPlainText(text: string): RichNodeJSON {
  if (!text) return EMPTY_RICH_DOC;
  const lines = text.split(/\r\n|\r|\n/);
  return {
    type: "doc",
    content: lines.map((line) =>
      line.length > 0
        ? { type: "paragraph", content: [{ type: "text", text: line }] }
        : { type: "paragraph" },
    ),
  };
}

/** Collects all `@mention` target paths/labels present inside a ProseMirror document. */
export function extractMentionPathsFromDoc(doc: RichNodeJSON | null | undefined): string[] {
  const out: string[] = [];
  const visit = (node: RichNodeJSON | null | undefined) => {
    if (!node) return;
    if (node.type === "mention" && node.attrs && typeof node.attrs === "object") {
      const attrs = node.attrs as Record<string, unknown>;
      const id = typeof attrs.id === "string" ? attrs.id : "";
      const label = typeof attrs.label === "string" ? attrs.label : "";
      if (id || label) out.push(id || label);
    }
    if (Array.isArray(node.content)) {
      for (const child of node.content) {
        visit(child);
      }
    }
  };
  visit(doc);
  return out;
}

/** Safely reads plain text from a `RichEditorPlugin.handlePaste` clipboard payload. */
export function extractClipboardPlainText(clipboard: unknown): string {
  if (!clipboard || typeof clipboard !== "object") return "";
  const c = clipboard as Record<string, unknown>;
  if (typeof c.text === "string") return c.text;
  if (typeof c.plainText === "string") return c.plainText;
  return "";
}

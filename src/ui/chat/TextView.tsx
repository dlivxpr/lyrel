import type { JSX, StyleProp, ViewStyle } from "nsh";
import {
  TextView as BaseTextView,
  type MarkdownExtension,
  type MarkdownOptions,
  type TextViewAlert,
  type TextViewBlock,
  type TextViewClasses,
  type TextViewCodeAction,
  type TextViewCodeActionEvent,
  type TextViewCodeBlock,
  type TextViewContextMenuSelectEvent,
  type TextViewCustomNode,
  type TextViewDocument,
  type TextViewFootnote,
  type TextViewImage,
  type TextViewImageContext,
  type TextViewImageLink,
  type TextViewInline,
  type TextViewLinkPressEvent,
  type TextViewLinks,
  type TextViewListItem,
  type TextViewMath,
  type TextViewMenuItem,
  type TextViewProps,
  type TextViewRange,
  type TextViewRef,
  type TextViewSelectionEvent,
  type TextViewStyles,
  type TextViewTable,
  type TextViewTaskPressEvent,
} from "nsh/base";

export type {
  MarkdownExtension,
  MarkdownOptions,
  TextViewAlert,
  TextViewBlock,
  TextViewClasses,
  TextViewCodeAction,
  TextViewCodeActionEvent,
  TextViewCodeBlock,
  TextViewContextMenuSelectEvent,
  TextViewCustomNode,
  TextViewDocument,
  TextViewFootnote,
  TextViewImage,
  TextViewImageContext,
  TextViewImageLink,
  TextViewInline,
  TextViewLinkPressEvent,
  TextViewLinks,
  TextViewListItem,
  TextViewMath,
  TextViewMenuItem,
  TextViewProps,
  TextViewRange,
  TextViewRef,
  TextViewSelectionEvent,
  TextViewStyles,
  TextViewTable,
  TextViewTaskPressEvent,
};

/**
 * Semantic theme defaults applied to `TextView` Markdown parts so headings,
 * inline code, alerts, math blocks, links, and tables stay visually unified across light/dark themes.
 */
export const DEFAULT_TEXT_VIEW_CLASSES: TextViewClasses = {
  code: "rounded-sm bg-surface-2 px-1.5 py-0.5 font-mono text-xs text-foreground",
  codeBlock: "rounded-lg border border-border bg-surface-2 font-mono text-xs",
  blockquote: "rounded-md border-l-3 border-surface-2 bg-surface-1 px-3 py-2 text-foreground/80",
  alert: "border-0 border-l-3 rounded-md px-3 py-2",
  alertNote: "border-info bg-info/10",
  alertTip: "border-success bg-status-success-tint",
  alertImportant: "border-status-merged bg-status-merged-tint",
  alertWarning: "border-warning bg-status-warning-tint",
  alertCaution: "border-status-danger bg-status-danger-tint",
  link: "text-brand-accent-bright",
  table: "rounded-md border border-border",
};

/**
 * Rewrites standalone single-line `$$ <expr> $$` blocks (outside fenced code blocks)
 * into multi-line `$$\n<expr>\n$$` form so `nsh/base` `TextView`'s markdown parser
 * emits a centered `mathBlock` instead of an inline `math` paragraph.
 */
export function normalizeBlockMathMarkdown(markdown: string): string {
  if (!markdown.includes("$$")) return markdown;
  const lineEnding = markdown.includes("\r\n") ? "\r\n" : "\n";
  const lines = markdown.split(/\r?\n/);
  const out: string[] = [];
  let fenceChar: "`" | "~" | null = null;
  let fenceLen = 0;

  for (const line of lines) {
    const prefixMatch = /^(\s*(?:>\s*)*)(.*)$/.exec(line);
    const prefix = prefixMatch ? prefixMatch[1] : "";
    const content = prefixMatch ? prefixMatch[2] : line;

    if (fenceChar !== null) {
      out.push(line);
      const trimmed = content.trim();
      if (
        trimmed.length >= fenceLen &&
        trimmed.split("").every((ch) => ch === fenceChar)
      ) {
        fenceChar = null;
        fenceLen = 0;
      }
      continue;
    }

    const fenceOpen = /^(`{3,}|~{3,})(.*)$/.exec(content);
    if (fenceOpen) {
      const marker = fenceOpen[1];
      const ch = marker[0] as "`" | "~";
      const info = fenceOpen[2];
      if (!(ch === "`" && info.includes("`"))) {
        fenceChar = ch;
        fenceLen = marker.length;
        out.push(line);
        continue;
      }
    }

    const trimmedEnd = content.trimEnd();
    if (
      trimmedEnd.length > 4 &&
      trimmedEnd.startsWith("$$") &&
      trimmedEnd.endsWith("$$")
    ) {
      const expr = trimmedEnd.slice(2, -2);
      const trimmedExpr = expr.trim();
      if (trimmedExpr.length > 0 && !expr.includes("$$")) {
        out.push(`${prefix}$$`);
        out.push(`${prefix}${trimmedExpr}`);
        out.push(`${prefix}$$`);
        continue;
      }
    }

    out.push(line);
  }

  return out.join(lineEnding);
}

/**
 * Styled 1:1 wrapper around `nsh/base` `TextView`.
 *
 * NOTE (NSH 0.12.0): `selectable` enables native text selection **per block**
 * (each paragraph/heading/code block independently), not cross-block selection.
 */
function TextViewImpl(props: TextViewProps & { style?: StyleProp<ViewStyle> }): JSX.Element {
  return (
    <BaseTextView
      {...props}
      markdown={
        props.markdown != null ? normalizeBlockMathMarkdown(props.markdown) : props.markdown
      }
      document={props.document}
      html={props.html}
      options={props.options}
      classes={{
        ...DEFAULT_TEXT_VIEW_CLASSES,
        ...(props.classes ?? {}),
      }}
    />
  );
}

/** Styled `TextView` with static `parse`, `parseHtml`, and `plainText` helpers preserved. */
export const TextView: typeof BaseTextView = Object.assign(TextViewImpl, {
  parse: (
    markdown: string,
    options?: MarkdownOptions | null,
    extensions?: MarkdownExtension[] | null,
  ) => BaseTextView.parse(normalizeBlockMathMarkdown(markdown), options, extensions),
  parseHtml: BaseTextView.parseHtml,
  plainText: BaseTextView.plainText,
});

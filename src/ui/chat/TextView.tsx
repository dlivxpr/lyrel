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
 * inline code, alerts, links, and tables stay visually unified across light/dark themes.
 */
const DEFAULT_TEXT_VIEW_CLASSES: TextViewClasses = {
  code: "rounded-sm bg-surface-2 px-1.5 py-0.5 font-mono text-xs text-foreground",
  codeBlock: "rounded-lg border border-border bg-surface-2 font-mono text-xs",
  blockquote: "rounded-md border-l-3 border-surface-2 bg-surface-1 px-3 py-2 text-foreground/80",
  link: "text-brand-accent-bright",
  table: "rounded-md border border-border",
};

/**
 * Styled 1:1 wrapper around `nsh/base` `TextView`.
 *
 * NOTE (NSH 0.11.0): `selectable` enables native text selection **per block**
 * (each paragraph/heading/code block independently), not cross-block selection.
 */
function TextViewImpl(props: TextViewProps & { style?: StyleProp<ViewStyle> }): JSX.Element {
  return (
    <BaseTextView
      {...props}
      classes={{
        ...DEFAULT_TEXT_VIEW_CLASSES,
        ...(props.classes ?? {}),
      }}
    />
  );
}

/** Styled `TextView` with static `parse`, `parseHtml`, and `plainText` helpers preserved. */
export const TextView: typeof BaseTextView = Object.assign(TextViewImpl, {
  parse: BaseTextView.parse,
  parseHtml: BaseTextView.parseHtml,
  plainText: BaseTextView.plainText,
});

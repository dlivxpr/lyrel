import type { JSX, StyleProp, ViewStyle } from "nsh";
import {
  baseKeymap,
  characterCount,
  createRichEditor,
  exitSuggestion,
  focus,
  history,
  insertContent,
  insertMention,
  insertText,
  keymap as richKeymap,
  link,
  markdown,
  redo,
  replaceSuggestion,
  RichEditor as BaseRichEditor,
  RichEditorPlugin,
  setSuggestionOpen,
  starterKeymap,
  starterKit,
  starterSchema,
  suggestion,
  undo,
  withMention,
  type RichCharacterCountOptions,
  type RichClipboardContent,
  type RichCommand,
  type RichCommandName,
  type RichEditorChange,
  type RichEditorClasses,
  type RichEditorFile,
  type RichEditorOptions,
  type RichEditorPastedFiles,
  type RichEditorProps,
  type RichEditorRef,
  type RichEditorScrollOptions,
  type RichEditorSelection,
  type RichEditorSession,
  type RichEditorStateJSON,
  type RichEditorStyles,
  type RichEditorTableMenu,
  type RichEditorUnreadFile,
  type RichHistoryOptions,
  type RichLinkOptions,
  type RichMarkdownOptions,
  type RichMentionOptions,
  type RichNodeJSON,
  type RichPluginSpec,
  type RichRange,
  type RichSchema,
  type RichSchemaSpec,
  type RichSelectionJSON,
  type RichSliceJSON,
  type RichSuggestionOptions,
  type RichSuggestionState,
} from "nsh/base";

export {
  baseKeymap,
  characterCount,
  createRichEditor,
  exitSuggestion,
  focus,
  history,
  insertContent,
  insertMention,
  insertText,
  link,
  markdown,
  redo,
  replaceSuggestion,
  RichEditorPlugin,
  richKeymap,
  setSuggestionOpen,
  starterKeymap,
  starterKit,
  starterSchema,
  suggestion,
  undo,
  withMention,
};

export type {
  RichCharacterCountOptions,
  RichClipboardContent,
  RichCommand,
  RichCommandName,
  RichEditorChange,
  RichEditorClasses,
  RichEditorFile,
  RichEditorOptions,
  RichEditorPastedFiles,
  RichEditorProps,
  RichEditorRef,
  RichEditorScrollOptions,
  RichEditorSelection,
  RichEditorSession,
  RichEditorStateJSON,
  RichEditorStyles,
  RichEditorTableMenu,
  RichEditorUnreadFile,
  RichHistoryOptions,
  RichLinkOptions,
  RichMarkdownOptions,
  RichMentionOptions,
  RichNodeJSON,
  RichPluginSpec,
  RichRange,
  RichSchema,
  RichSchemaSpec,
  RichSelectionJSON,
  RichSliceJSON,
  RichSuggestionOptions,
  RichSuggestionState,
};

const DEFAULT_RICH_EDITOR_CLASSES: RichEditorClasses = {
  placeholder: "text-muted-foreground",
  caret: "bg-foreground",
};

/**
 * Styled 1:1 wrapper around `nsh/base` `RichEditor`.
 * All feature code (Composers, inline editors) imports `RichEditor` and its
 * ProseMirror/suggestion helpers strictly from `src/ui/` — never from `nsh/base`.
 */
export function RichEditor(props: RichEditorProps & { style?: StyleProp<ViewStyle> }): JSX.Element {
  return (
    <BaseRichEditor
      {...props}
      classes={{
        ...DEFAULT_RICH_EDITOR_CLASSES,
        ...(props.classes ?? {}),
      }}
    />
  );
}

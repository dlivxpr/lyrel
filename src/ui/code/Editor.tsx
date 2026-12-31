import type { JSX } from "nsh";
import {
  Editor as BaseEditor,
  type EditorBlock,
  type EditorBlockPlacement,
  type EditorBounds,
  type EditorChange,
  type EditorClasses,
  type EditorCodeActionRequest,
  type EditorCommand,
  type EditorCompletionAcceptEvent,
  type EditorCompletionItem,
  type EditorCompletionKind,
  type EditorCompletionRequest,
  type EditorCompletionTrigger,
  type EditorContextMenuEvent,
  type EditorDecoration,
  type EditorDefinitionRequest,
  type EditorDefinitionTrigger,
  type EditorDiagnostic,
  type EditorDiagnosticCodeDescription,
  type EditorDiagnosticRelatedInformation,
  type EditorDiagnosticSeverity,
  type EditorDiagnosticTag,
  type EditorEdit,
  type EditorFoldRange,
  type EditorGutterMark,
  type EditorGutterPlacement,
  type EditorHoverEvent,
  type EditorInlineCompletionRequest,
  type EditorLocation,
  type EditorOverviewRulerLane,
  type EditorOverviewRulerMark,
  type EditorPosition,
  type EditorProps as BaseEditorProps,
  type EditorRange,
  type EditorRect,
  type EditorRef,
  type EditorReplaceAll,
  type EditorSearch,
  type EditorSearchResult,
  type EditorSelection,
  type EditorStyles,
  type EditorTextPressEvent,
  type EditorToken,
} from "nsh/base";
import { t } from "nsh/i18n";
import { effectiveReducedMotion } from "../controls/styles";

export type {
  EditorBlock,
  EditorBlockPlacement,
  EditorBounds,
  EditorChange,
  EditorClasses,
  EditorCodeActionRequest,
  EditorCommand,
  EditorCompletionAcceptEvent,
  EditorCompletionItem,
  EditorCompletionKind,
  EditorCompletionRequest,
  EditorCompletionTrigger,
  EditorContextMenuEvent,
  EditorDecoration,
  EditorDefinitionRequest,
  EditorDefinitionTrigger,
  EditorDiagnostic,
  EditorDiagnosticCodeDescription,
  EditorDiagnosticRelatedInformation,
  EditorDiagnosticSeverity,
  EditorDiagnosticTag,
  EditorEdit,
  EditorFoldRange,
  EditorGutterMark,
  EditorGutterPlacement,
  EditorHoverEvent,
  EditorInlineCompletionRequest,
  EditorLocation,
  EditorOverviewRulerLane,
  EditorOverviewRulerMark,
  EditorPosition,
  EditorRange,
  EditorRect,
  EditorRef,
  EditorReplaceAll,
  EditorSearch,
  EditorSearchResult,
  EditorSelection,
  EditorStyles,
  EditorTextPressEvent,
  EditorToken,
};

/**
 * Props for the shared Lyrel `Editor` control (`src/ui/` 1:1 wrapper over
 * `nsh/base` `Editor`).
 *
 * Enforces `DESIGN.md` red lines:
 * - Surface, gutter, caret, selection, search, diagnostic, and completion colors
 *   come exclusively from semantic theme tokens with zero raw colors.
 * - Transitions respect `reduceMotion` (or explicit `reducedMotion` override).
 * - Exposes a localized default accessible name and visible focus ring.
 */
export interface EditorProps extends BaseEditorProps {
  /** Optional reduced-motion override for previews and tests. */
  reducedMotion?: boolean;
}

/**
 * Builds semantic token default classes for all `Editor` parts.
 */
export function buildDefaultEditorClasses(reduced: boolean = false): EditorClasses {
  return {
    gutter: "bg-muted/40 border-r border-border",
    lineNumber: "text-muted-foreground tabular-nums",
    activeLineNumber: "text-foreground font-medium tabular-nums",
    foldMarker: reduced
      ? "text-muted-foreground"
      : "text-muted-foreground transition-colors duration-120 hover:text-foreground",
    overviewRuler: "bg-muted/20",
    content: "bg-card text-card-foreground",
    line: "text-card-foreground",
    activeLine: "bg-muted/50",
    selection: "bg-primary/20",
    caret: "bg-primary",
    composition: "underline text-foreground",
    searchMatch: "bg-warning/25",
    currentSearchMatch: "bg-warning/50 border border-warning",
    matchingBracket: "border border-ring bg-accent/60",
    indentGuide: "bg-border",
    foldPlaceholder: "text-muted-foreground bg-muted rounded-sm px-1",
    placeholder: "text-muted-foreground",
    diagnosticError: "text-destructive underline",
    diagnosticWarning: "text-warning underline",
    diagnosticInfo: "text-info underline",
    diagnosticHint: "text-muted-foreground underline",
    unnecessaryText: "text-muted-foreground opacity-70",
    deprecatedText: "text-muted-foreground line-through",
    whitespace: "text-muted-foreground/50",
    ruler: "bg-border",
    selectionHandle: "bg-primary",
    selectionHandleStart: "bg-primary",
    selectionHandleEnd: "bg-primary",
    completionMenu:
      "rounded-(--radius) border border-border bg-popover text-popover-foreground shadow-md",
    completionItem: "text-popover-foreground",
    selectedCompletionItem: "bg-accent text-accent-foreground",
    completionMatch: "font-semibold text-primary",
    completionDetail: "text-muted-foreground",
    completionKind: "text-muted-foreground",
    completionDocumentation:
      "rounded-(--radius) border border-border bg-popover text-popover-foreground shadow-md",
    inlineCompletion: "text-muted-foreground",
    definitionLink: "underline text-primary",
  };
}

/**
 * Shared 1:1 wrapper around `nsh/base` `Editor` with semantic tokens,
 * `reduceMotion`-aware styling, keyboard focus ring, and accessibility defaults.
 * Feature panels must import `Editor` from `src/ui/` instead of `nsh/base`.
 */
export function Editor(props: EditorProps): JSX.Element {
  const reduced = () => effectiveReducedMotion(props.reducedMotion);
  const mergedClasses = (): EditorClasses => ({
    ...buildDefaultEditorClasses(reduced()),
    ...(props.classes ?? {}),
  });

  return (
    <BaseEditor
      ref={props.ref}
      testID={props.testID}
      value={props.value}
      defaultValue={props.defaultValue}
      language={props.language}
      placeholder={props.placeholder}
      readOnly={props.readOnly}
      autoFocus={props.autoFocus}
      lineNumbers={props.lineNumbers}
      softWrap={props.softWrap}
      tabSize={props.tabSize}
      hardTabs={props.hardTabs}
      folding={props.folding}
      autoClose={props.autoClose}
      autoIndent={props.autoIndent}
      activeLine={props.activeLine}
      indentGuides={props.indentGuides}
      scrollBeyondLastLine={props.scrollBeyondLastLine}
      scrollbarInset={props.scrollbarInset}
      fontFamily={props.fontFamily}
      fontSize={props.fontSize}
      lineHeight={props.lineHeight}
      search={props.search}
      diagnostics={props.diagnostics}
      decorations={props.decorations}
      blocks={props.blocks}
      renderBlock={props.renderBlock}
      gutterDecorationsWidth={props.gutterDecorationsWidth}
      classes={mergedClasses()}
      styles={props.styles}
      accessibilityLabel={props.accessibilityLabel ?? t("code.editor.accessibilityLabel")}
      accessibilityHint={props.accessibilityHint}
      accessibilityState={props.accessibilityState}
      accessible={props.accessible}
      role={props.role}
      showWhitespaces={props.showWhitespaces}
      rulers={props.rulers}
      minRows={props.minRows}
      maxRows={props.maxRows}
      cursorSurroundingLines={props.cursorSurroundingLines}
      foldRanges={props.foldRanges}
      highlighting={props.highlighting}
      completion={props.completion}
      completionTriggerCharacters={props.completionTriggerCharacters}
      inlineCompletionDelay={props.inlineCompletionDelay}
      pasteBehavior={props.pasteBehavior}
      onChange={props.onChange}
      onSelectionChange={props.onSelectionChange}
      onFocus={props.onFocus}
      onBlur={props.onBlur}
      onSearchChange={props.onSearchChange}
      onLineNumberPress={props.onLineNumberPress}
      onContextMenu={props.onContextMenu}
      onHover={props.onHover}
      onHoverEnd={props.onHoverEnd}
      onTextPress={props.onTextPress}
      onFindWithSelection={props.onFindWithSelection}
      onFoldChange={props.onFoldChange}
      onCompletionRequest={props.onCompletionRequest}
      onCompletionAccept={props.onCompletionAccept}
      onInlineCompletionRequest={props.onInlineCompletionRequest}
      onDefinitionRequest={props.onDefinitionRequest}
      onCodeActionRequest={props.onCodeActionRequest}
      onScroll={props.onScroll}
      onPaste={props.onPaste}
      style={props.style}
      class={`rounded-(--radius) border border-border bg-card focus-visible:ring-2 focus-visible:ring-ring ${
        reduced() ? "" : "transition-colors duration-120"
      } ${props.class ?? ""}`}
    />
  );
}

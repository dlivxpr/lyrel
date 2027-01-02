/**
 * Inline Find & Replace toolbar for [`EditorPanel`].
 */
import { cleanup, keymap as appKeymap, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { Button, IconButton, Input, Separator } from "../ui";

export interface EditorFindReplaceBarProps {
  readonly query: () => string;
  readonly replaceText: () => string;
  readonly caseSensitive: () => boolean;
  readonly wholeWord: () => boolean;
  readonly regex: () => boolean;
  readonly matchLabel: () => string;
  readonly readOnly: () => boolean;
  readonly replaceNotice: () => string | null;
  readonly reducedMotion: () => boolean;
  readonly onQueryChange: (value: string) => void;
  readonly onReplaceTextChange: (value: string) => void;
  readonly onToggleCaseSensitive: () => void;
  readonly onToggleWholeWord: () => void;
  readonly onToggleRegex: () => void;
  readonly onFindPrev: () => void;
  readonly onFindNext: () => void;
  readonly onReplaceOne: () => void;
  readonly onReplaceAll: () => void;
  readonly onClose: (restoreFocus: boolean) => void;
}

/**
 * Renders the editor find & replace control strip with focus-scoped `Escape` dismissal.
 */
export function EditorFindReplaceBar(props: EditorFindReplaceBarProps): JSX.Element {
  let stopEscapeKey: (() => void) | null = null;

  const clearEscapeKey = () => {
    stopEscapeKey?.();
    stopEscapeKey = null;
  };

  cleanup(clearEscapeKey);

  return (
    <View
      testID="editor-find-bar"
      class="flex-row flex-wrap items-center gap-1.5 border-b border-border bg-muted/40 px-3 py-1.5"
    >
      <Input
        testID="editor-find-input"
        size="sm"
        value={props.query()}
        placeholder={t("editorPanel.findPlaceholder")}
        onFocus={() => {
          clearEscapeKey();
          stopEscapeKey = appKeymap.bind(
            "escape",
            () => props.onClose(true),
            { forFocus: true },
          );
        }}
        onBlur={clearEscapeKey}
        onChange={({ value }) => props.onQueryChange(value)}
        class="w-40"
      />
      <Button
        testID="editor-find-case-btn"
        size="sm"
        variant={props.caseSensitive() ? "secondary" : "ghost"}
        reducedMotion={props.reducedMotion()}
        onPress={props.onToggleCaseSensitive}
      >
        {t("editorPanel.caseSensitive")}
      </Button>
      <Button
        testID="editor-find-word-btn"
        size="sm"
        variant={props.wholeWord() ? "secondary" : "ghost"}
        reducedMotion={props.reducedMotion()}
        onPress={props.onToggleWholeWord}
      >
        {t("editorPanel.wholeWord")}
      </Button>
      <Button
        testID="editor-find-regex-btn"
        size="sm"
        variant={props.regex() ? "secondary" : "ghost"}
        reducedMotion={props.reducedMotion()}
        onPress={props.onToggleRegex}
      >
        {t("editorPanel.regexMode")}
      </Button>
      <Text
        testID="editor-find-count"
        class="px-1 font-mono text-xs text-muted-foreground tabular-nums"
      >
        {props.matchLabel()}
      </Text>
      <IconButton
        testID="editor-find-prev-btn"
        icon="chevron-up"
        size="sm"
        variant="ghost"
        accessibilityLabel={t("editorPanel.findPrev")}
        onPress={props.onFindPrev}
      />
      <IconButton
        testID="editor-find-next-btn"
        icon="chevron-down"
        size="sm"
        variant="ghost"
        accessibilityLabel={t("editorPanel.findNext")}
        onPress={props.onFindNext}
      />
      <Separator orientation="vertical" class="h-4" />
      <Input
        testID="editor-replace-input"
        size="sm"
        value={props.replaceText()}
        placeholder={t("editorPanel.replacePlaceholder")}
        onChange={({ value }) => props.onReplaceTextChange(value)}
        class="w-36"
      />
      <Button
        testID="editor-replace-one-btn"
        size="sm"
        variant="outline"
        disabled={props.readOnly()}
        reducedMotion={props.reducedMotion()}
        onPress={props.onReplaceOne}
      >
        {t("editorPanel.replaceOne")}
      </Button>
      <Button
        testID="editor-replace-all-btn"
        size="sm"
        variant="outline"
        disabled={props.readOnly()}
        reducedMotion={props.reducedMotion()}
        onPress={props.onReplaceAll}
      >
        {t("editorPanel.replaceAll")}
      </Button>
      {() =>
        props.replaceNotice() ? (
          <Text testID="editor-replace-notice" class="text-xs text-muted-foreground">
            {props.replaceNotice()}
          </Text>
        ) : null
      }
      <IconButton
        testID="editor-find-close-btn"
        icon="x"
        size="sm"
        variant="ghost"
        accessibilityLabel={t("editorPanel.findClose")}
        onPress={() => props.onClose(false)}
      />
    </View>
  );
}

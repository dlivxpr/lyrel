/**
 * Non-code media & Markdown preview surfaces for [`EditorPanel`].
 */
import { Image, Scroll, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import {
  codeFontFamily,
  codeFontSize,
  contentFontSize,
} from "../store";
import { Button, Icon, Surface, TextView } from "../ui";
import { buildImageDataUri, formatByteSize } from "./file_routing";

export interface EditorImagePreviewProps {
  readonly path: () => string;
  readonly mimeType: () => string;
  readonly diskContent: () => string;
  readonly size: () => number;
}

/** Displays decoded image files with MIME and byte size metadata. */
export function EditorImagePreview(props: EditorImagePreviewProps): JSX.Element {
  const uri = () => buildImageDataUri(props.mimeType(), props.diskContent(), props.path());
  return (
    <Scroll testID="editor-image-preview" class="flex-1 bg-muted/20 p-4">
      <Surface variant="card" class="items-center gap-3 p-4">
        {() =>
          uri() ? (
            <Image
              testID="editor-image-element"
              src={uri()!}
              accessibilityLabel={t("editorPanel.preview.imageLabel")}
              style={{ width: 480, height: 320, objectFit: "contain" }}
            />
          ) : (
            <Text class="text-xs text-muted-foreground">
              {t("editorPanel.preview.imageUnavailable")}
            </Text>
          )
        }
        <View class="flex-row items-center gap-3">
          <Text class="text-xs text-muted-foreground">
            {() => t("editorPanel.preview.mimeLabel", { mime: props.mimeType() })}
          </Text>
          <Text class="text-xs text-muted-foreground tabular-nums">
            {() => t("editorPanel.preview.sizeLabel", { size: formatByteSize(props.size()) })}
          </Text>
        </View>
      </Surface>
    </Scroll>
  );
}

export interface EditorBinaryPreviewProps {
  readonly mimeType: () => string;
  readonly size: () => number;
  readonly message: () => string | null;
  readonly messageIsError: () => boolean;
  readonly reducedMotion: () => boolean;
  readonly onDownload: () => void;
  readonly onOpenExternal: () => void;
  readonly onRevealInFolder: () => void;
}

/** Fallback card for binary/PDF files with download, external open, and reveal actions. */
export function EditorBinaryPreview(props: EditorBinaryPreviewProps): JSX.Element {
  return (
    <View
      testID="editor-binary-preview"
      class="flex-1 items-center justify-center p-6"
    >
      <Surface variant="card" class="w-full max-w-md items-center gap-3 p-6">
        <Icon name="file" size="lg" tone="muted-foreground" />
        <Text class="text-center text-sm font-semibold text-foreground">
          {t("editorPanel.preview.binaryTitle")}
        </Text>
        <Text class="text-center text-xs text-muted-foreground">
          {t("editorPanel.preview.binaryDescription")}
        </Text>
        <View class="flex-row items-center gap-3">
          <Text testID="editor-binary-mime" class="text-xs text-muted-foreground">
            {() => t("editorPanel.preview.mimeLabel", { mime: props.mimeType() })}
          </Text>
          <Text
            testID="editor-binary-size"
            class="text-xs text-muted-foreground tabular-nums"
          >
            {() => t("editorPanel.preview.sizeLabel", { size: formatByteSize(props.size()) })}
          </Text>
        </View>
        <View class="flex-row flex-wrap items-center justify-center gap-2 pt-1">
          <Button
            testID="editor-binary-download-btn"
            size="sm"
            variant="primary"
            reducedMotion={props.reducedMotion()}
            onPress={props.onDownload}
          >
            {t("editorPanel.preview.downloadButton")}
          </Button>
          <Button
            testID="editor-binary-open-btn"
            size="sm"
            variant="outline"
            reducedMotion={props.reducedMotion()}
            onPress={props.onOpenExternal}
          >
            {t("editorPanel.preview.openExternalButton")}
          </Button>
          <Button
            testID="editor-binary-reveal-btn"
            size="sm"
            variant="outline"
            reducedMotion={props.reducedMotion()}
            onPress={props.onRevealInFolder}
          >
            {t("editorPanel.preview.revealInFolderButton")}
          </Button>
        </View>
        {() =>
          props.message() ? (
            <Text
              testID="editor-binary-message"
              class={`text-center text-xs ${
                props.messageIsError() ? "text-destructive" : "text-muted-foreground"
              }`}
            >
              {() => props.message() ?? ""}
            </Text>
          ) : null
        }
      </Surface>
    </View>
  );
}

export interface EditorMarkdownPreviewProps {
  readonly content: () => string;
}

/** Read-only rendered Markdown view matching editor typography preferences. */
export function EditorMarkdownPreview(props: EditorMarkdownPreviewProps): JSX.Element {
  return (
    <Scroll testID="editor-markdown-preview" class="flex-1 bg-card p-4">
      <TextView
        testID="editor-markdown-textview"
        markdown={props.content()}
        styles={{
          root: { fontSize: contentFontSize() },
          paragraph: { fontSize: contentFontSize() },
          code: {
            fontSize: codeFontSize(),
            ...(codeFontFamily() ? { fontFamily: codeFontFamily() } : {}),
          },
          codeBlock: {
            fontSize: codeFontSize(),
            ...(codeFontFamily() ? { fontFamily: codeFontFamily() } : {}),
          },
        }}
        selectable
      />
    </Scroll>
  );
}

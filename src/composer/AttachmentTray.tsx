import { cleanup, Scroll, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { commandBus } from "../actions";
import { Badge, Button, Dialog, Icon, IconButton, Surface } from "../ui";
import {
  attachmentIconContract,
  formatByteSize,
  type AttachmentKind,
  type ComposerAttachment,
} from "./attachments";

export interface AttachmentTrayProps {
  /** Ordered list of draft attachments rendered directly above the composer input. */
  attachments: readonly ComposerAttachment[];
  /** Called when the user removes an attachment chip. */
  onRemove: (attachmentId: string) => void;
  /** Optional stable test identifier. */
  testID?: string;
}

function kindLabel(kind: AttachmentKind): string {
  switch (kind) {
    case "file":
      return t("composerDeep.attachmentKindFile");
    case "image":
      return t("composerDeep.attachmentKindImage");
    case "text_snippet":
      return t("composerDeep.attachmentKindSnippet");
    case "chat_history":
      return t("composerDeep.attachmentKindHistory");
    case "forge":
      return t("composerDeep.attachmentKindForge");
    case "review_annotation":
      return t("composerDeep.attachmentKindReview");
    case "plugin":
      return t("composerDeep.attachmentKindPlugin");
  }
}

/**
 * Horizontal scrollable `AttachmentTray` rendered directly above `RichEditor`.
 * Supports Slice 1 types (local file, image, folded text snippet, fork `chat_history`)
 * and reserved extension types (Forge, Review annotation, Plugin) through the shared
 * serializable `AttachmentIconContract`.
 */
export function AttachmentTray(props: AttachmentTrayProps): JSX.Element {
  const previewAttachment = signal<ComposerAttachment | null>(null);
  let popOverlay: (() => void) | null = null;

  const detachOverlay = () => {
    popOverlay?.();
    popOverlay = null;
  };

  const openPreview = (att: ComposerAttachment) => {
    previewAttachment.set(att);
    if (!popOverlay) {
      popOverlay = commandBus.pushOverlay({
        id: "attachment-snippet-preview-dialog",
        dismiss: closePreview,
      });
    }
  };

  const closePreview = () => {
    detachOverlay();
    previewAttachment.set(null);
  };

  cleanup(() => detachOverlay());

  return (
    <View testID={props.testID ?? "composer-attachment-tray-wrap"}>
      {() => {
        const list = props.attachments;
        if (list.length === 0) return null;

        return (
          <View
            testID="composer-attachment-tray"
            accessibilityLabel={t("composerDeep.attachmentTrayLabel")}
            class="gap-1 pb-1"
          >
            <Scroll horizontal>
              <View class="flex-row items-center gap-1.5 py-0.5">
                {list.map((att) => {
                  const contract = attachmentIconContract(att);
                  const canPreview =
                    (att.kind === "text_snippet" ||
                      att.kind === "chat_history" ||
                      att.kind === "review_annotation") &&
                    Boolean(att.content);

                  return (
                    <Surface
                      testID={`attachment-chip-${att.id}`}
                      variant="muted"
                      class={
                        att.status === "error"
                          ? "flex-row items-center gap-1.5 border border-destructive/60 bg-destructive/10 px-2 py-1"
                          : "flex-row items-center gap-1.5 border border-border bg-secondary/60 px-2 py-1"
                      }
                    >
                      <Icon
                        name={contract.iconName}
                        size="sm"
                        tone={att.status === "error" ? "destructive" : "muted-foreground"}
                      />
                      {canPreview ? (
                        <Button
                          testID={`attachment-preview-${att.id}`}
                          variant="ghost"
                          size="sm"
                          onPress={() => openPreview(att)}
                        >
                          <Text class="text-xs font-medium text-foreground">
                            {contract.label}
                          </Text>
                        </Button>
                      ) : (
                        <Text class="text-xs font-medium text-foreground">
                          {contract.label}
                        </Text>
                      )}
                      <Badge
                        variant={
                          att.status === "error"
                            ? "destructive"
                            : att.status === "uploaded"
                              ? "success"
                              : "outline"
                        }
                        size="sm"
                      >
                        {att.status === "uploading"
                          ? t("composerDeep.attachmentUploading")
                          : att.status === "uploaded"
                            ? t("composerDeep.attachmentUploaded")
                            : att.status === "error"
                              ? t("composerDeep.attachmentError")
                              : kindLabel(contract.kind)}
                      </Badge>
                      {att.sizeBytes > 0 ? (
                        <Text class="text-xs text-muted-foreground tabular-nums">
                          {formatByteSize(att.sizeBytes)}
                        </Text>
                      ) : null}
                      <IconButton
                        testID={`attachment-remove-${att.id}`}
                        icon="x"
                        size="sm"
                        variant="ghost"
                        accessibilityLabel={t("composerDeep.attachmentRemove", {
                          name: contract.label,
                        })}
                        onPress={() => props.onRemove(att.id)}
                      />
                    </Surface>
                  );
                })}
              </View>
            </Scroll>
          </View>
        );
      }}

      {() => {
        const preview = previewAttachment();
        if (!preview) return null;
        return (
          <Dialog
            testID="attachment-snippet-preview-dialog"
            open
            accessibilityLabel={t("composerDeep.attachmentSnippetPreview")}
            onOpenChange={({ open }) => {
              if (!open) closePreview();
            }}
          >
            <View class="gap-3 p-4">
              <View class="flex-row items-center justify-between gap-2">
                <Text role="header" class="text-sm font-semibold text-foreground">
                  {preview.label}
                </Text>
                <Badge variant="outline" size="sm">
                  {kindLabel(preview.kind)}
                </Badge>
              </View>
              <Scroll class="max-h-72 rounded-md border border-border bg-muted p-2.5">
                <Text class="font-mono text-xs text-foreground">
                  {preview.content ?? ""}
                </Text>
              </Scroll>
              <View class="flex-row justify-end">
                <Button
                  testID="attachment-snippet-preview-close"
                  variant="outline"
                  size="sm"
                  onPress={closePreview}
                >
                  {t("composerDeep.attachmentClosePreview")}
                </Button>
              </View>
            </View>
          </Dialog>
        );
      }}
    </View>
  );
}

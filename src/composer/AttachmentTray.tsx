import { cleanup, Image, Scroll, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { commandBus } from "../actions";
import { Badge, Button, Dialog, Icon, IconButton, Popover, Surface } from "../ui";
import {
  attachmentIconContract,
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
      return t("composerControls.attachmentKindFile");
    case "image":
      return t("composerControls.attachmentKindImage");
    case "text_snippet":
      return t("composerControls.attachmentKindSnippet");
    case "chat_history":
      return t("composerControls.attachmentKindHistory");
    case "forge":
      return t("composerControls.attachmentKindForge");
    case "review_annotation":
      return t("composerControls.attachmentKindReview");
    case "plugin":
      return t("composerControls.attachmentKindPlugin");
  }
}

/**
 * Horizontal scrollable `AttachmentTray` rendered directly above `RichEditor`.
 * Supports core attachment types (local file, image, folded text snippet, fork `chat_history`)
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
        const rawList = props.attachments;
        if (rawList.length === 0) return null;
        // Paseo order: images first, then other attachments.
        const list = [
          ...rawList.filter((a) => a.kind === "image"),
          ...rawList.filter((a) => a.kind !== "image"),
        ];

        const renderChip = (att: ComposerAttachment) => {
          const contract = attachmentIconContract(att);
          const canPreview =
            (att.kind === "text_snippet" ||
              att.kind === "chat_history" ||
              att.kind === "review_annotation" ||
              att.kind === "image") &&
            Boolean(att.content || att.dataUrl);

          return (
            <Surface
              testID={`attachment-chip-${att.id}`}
              variant="muted"
              class={`h-7 max-w-[260px] flex-row items-center gap-1.5 rounded-md border px-2 py-0 ${
                att.status === "error"
                  ? "border-status-danger/60 bg-status-danger-tint"
                  : "border-border bg-surface-2"
              }`}
            >
              {att.kind === "image" && att.dataUrl ? (
                <Image
                  src={att.dataUrl}
                  accessibilityLabel={contract.label}
                  class="size-4.5 rounded-sm object-cover"
                />
              ) : (
                <Icon
                  name={contract.iconName}
                  size="xs"
                  tone={att.status === "error" ? "status-danger" : "muted-foreground"}
                />
              )}
              {canPreview ? (
                <Button
                  testID={`attachment-preview-${att.id}`}
                  variant="ghost"
                  size="sm"
                  class="h-6 min-w-0 px-0.5 py-0"
                  onPress={() => openPreview(att)}
                >
                  <Text class="truncate text-xs font-medium text-foreground">
                    {contract.label}
                  </Text>
                </Button>
              ) : (
                <Text class="truncate text-xs font-medium text-foreground">
                  {contract.label}
                </Text>
              )}
              {att.status === "uploading" ? (
                <Badge variant="outline" size="sm">
                  {t("composerControls.attachmentUploading")}
                </Badge>
              ) : att.status === "error" ? (
                <Badge variant="destructive" size="sm">
                  {t("composerControls.attachmentError")}
                </Badge>
              ) : null}
              <IconButton
                testID={`attachment-remove-${att.id}`}
                icon="x"
                size="sm"
                variant="ghost"
                accessibilityLabel={t("composerControls.attachmentRemove", {
                  name: contract.label,
                })}
                class="size-5"
                onPress={() => props.onRemove(att.id)}
              />
            </Surface>
          );
        };

        // Paseo auto-collapse: when more than 4 attachments exist, collapse into a single summary chip + popover list.
        if (list.length > 4) {
          const imgCount = list.filter((a) => a.kind === "image").length;
          const countText =
            list.length === 1
              ? t("composer.queue.attachmentCount_one", { count: 1 })
              : t("composer.queue.attachmentCount_other", { count: list.length });
          const imageText =
            imgCount === 1
              ? t("composer.attachments.kindImage_one", { count: 1 })
              : imgCount > 1
                ? t("composer.attachments.kindImage_other", { count: imgCount })
                : null;
          const summary = imageText ? `${countText} · ${imageText}` : countText;
          return (
            <View
              testID="composer-attachment-tray"
              accessibilityLabel={t("composerControls.attachmentTrayLabel")}
              class="flex-row items-center pb-1"
            >
              <Popover
                placement="top"
                align="start"
                offset={8}
                trigger={
                  <View
                    testID="composer-attachment-summary-chip"
                    class="h-7 flex-row items-center gap-1.5 rounded-md border border-border bg-surface-2 px-2.5 hover:bg-surface-hover"
                  >
                    <Icon name="paperclip" size="xs" tone="muted-foreground" />
                    <Text class="text-xs font-medium text-foreground">{summary}</Text>
                    <Icon name="chevron-down" size="xs" tone="muted-foreground" />
                  </View>
                }
              >
                <Scroll class="max-h-56 w-64 p-1.5">
                  <View class="gap-1">
                    {list.map((att) => renderChip(att))}
                  </View>
                </Scroll>
              </Popover>
            </View>
          );
        }

        return (
          <View
            testID="composer-attachment-tray"
            accessibilityLabel={t("composerControls.attachmentTrayLabel")}
            class="gap-1 pb-1"
          >
            <Scroll horizontal>
              <View class="flex-row items-center gap-1.5 py-0.5">
                {list.map((att) => renderChip(att))}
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
            accessibilityLabel={t("composerControls.attachmentSnippetPreview")}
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
              {preview.kind === "image" && preview.dataUrl ? (
                <Image
                  src={preview.dataUrl}
                  accessibilityLabel={preview.label}
                  class="h-72 w-full rounded-md border border-border bg-surface-0 object-contain"
                />
              ) : (
                <Scroll class="max-h-72 rounded-md border border-border bg-muted p-2.5">
                  <Text class="font-mono text-xs text-foreground">
                    {preview.content ?? ""}
                  </Text>
                </Scroll>
              )}
              <View class="flex-row justify-end">
                <Button
                  testID="attachment-snippet-preview-close"
                  variant="outline"
                  size="sm"
                  onPress={closePreview}
                >
                  {t("composerControls.attachmentClosePreview")}
                </Button>
              </View>
            </View>
          </Dialog>
        );
      }}
    </View>
  );
}

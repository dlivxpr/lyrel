import { Image, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { Dialog, Icon, IconButton } from "../ui";

export interface AttachmentLightboxSource {
  readonly src: string;
  readonly alt?: string | null;
}

export interface AttachmentLightboxProps {
  /** Image source to preview, or `null` when closed. */
  source: AttachmentLightboxSource | null;
  /** Optional reduced-motion override for tests/previews. */
  reducedMotion?: boolean;
  /** Called when the user closes the lightbox (Escape, backdrop click, or close button). */
  onClose: () => void;
}

/**
 * Paseo-aligned `AttachmentLightbox` (`components/attachment-lightbox.tsx`):
 * full-screen dark backdrop (`bg-overlay-backdrop`), floating top-right `X` pill,
 * and centered fit image with NO dialog card chrome or title header bar.
 */
export function AttachmentLightbox(props: AttachmentLightboxProps): JSX.Element {
  const errored = signal(false);
  let lastSrc = "";

  return (
    <Dialog
      open={props.source !== null}
      testID="timeline-image-preview-dialog"
      accessibilityLabel={props.source?.alt || t("timeline.imagePreviewTitle")}
      reducedMotion={props.reducedMotion}
      backdropClass="bg-overlay-backdrop"
      class="h-full w-full max-w-none items-center justify-center border-0 bg-transparent p-4 shadow-none"
      onOpenChange={({ open }) => {
        if (!open) {
          errored.set(false);
          props.onClose();
        }
      }}
    >
      {() => {
        const src = props.source;
        if (!src) return null;
        if (src.src !== lastSrc) {
          lastSrc = src.src;
          queueMicrotask(() => errored.set(false));
        }

        return (
          <View testID="attachment-lightbox" class="h-full w-full flex-1">
            <View
              testID="attachment-lightbox-top-row"
              class="shrink-0 flex-row items-center justify-end px-2 pt-2"
            >
              <IconButton
                testID="timeline-image-preview-close"
                icon="x"
                size="md"
                variant="secondary"
                class="rounded-full border border-border-accent bg-surface-2/85 hover:bg-surface-2"
                accessibilityLabel={t("message.attachments.closeImage")}
                onPress={() => {
                  errored.set(false);
                  props.onClose();
                }}
              />
            </View>

            <View class="min-h-0 flex-1 items-center justify-center p-4">
              {errored() ? (
                <View class="items-center justify-center gap-2 py-12">
                  <Icon name="image" size="lg" tone="muted-foreground" />
                  <Text class="text-sm text-muted-foreground">
                    {t("message.attachments.imageLoadFailed")}
                  </Text>
                </View>
              ) : (
                <Image
                  src={src.src}
                  accessibilityLabel={src.alt ?? t("composer.attachments.openImage")}
                  style={{
                    width: 720,
                    height: 520,
                    maxWidth: 960,
                    maxHeight: 640,
                    objectFit: "contain",
                  }}
                  onError={() => errored.set(true)}
                />
              )}
            </View>
          </View>
        );
      }}
    </Dialog>
  );
}

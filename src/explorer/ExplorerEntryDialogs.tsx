import { effect, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import {
  Button,
  Dialog,
  Field,
  Input,
  Separator,
  Textarea,
} from "../ui";
import {
  computeUploadChunkCount,
  encodeUtf8Bytes,
  EXPLORER_MAX_UPLOAD_BYTES,
  validateEntryName,
  validateUploadFileName,
} from "./explorer_types";

export type EntryDialogMode = "newFile" | "newFolder" | "rename";

export interface EntryNameDialogProps {
  open: boolean;
  mode: EntryDialogMode;
  targetPath: string;
  initialValue?: string;
  pending?: boolean;
  error?: string | null;
  onOpenChange: (open: boolean) => void;
  onSubmit: (name: string) => void;
}

/**
 * Shared modal `Dialog` for creating a file, creating a folder, or renaming an
 * entry inside the **Explorer sidebar**. Validates names inline before submit.
 */
export function EntryNameDialog(props: EntryNameDialogProps): JSX.Element {
  const draft = signal("");
  const localError = signal<string | null>(null);

  effect(() => {
    const isOpen = props.open;
    const init = props.initialValue ?? "";
    if (!isOpen) return;
    let cancelled = false;
    void Promise.resolve().then(() => {
      if (cancelled) return;
      draft.set(init);
      localError.set(null);
    });
    return () => {
      cancelled = true;
    };
  });

  const title = () => {
    if (props.mode === "newFolder") return t("explorer.dialogs.newFolderTitle");
    if (props.mode === "rename") return t("explorer.dialogs.renameTitle");
    return t("explorer.dialogs.newFileTitle");
  };

  const description = () => {
    const location = props.targetPath || t("explorer.dialogs.rootFolder");
    if (props.mode === "newFolder") {
      return t("explorer.dialogs.newFolderDesc", { parent: location });
    }
    if (props.mode === "rename") {
      return t("explorer.dialogs.renameDesc", { path: location });
    }
    return t("explorer.dialogs.newFileDesc", { parent: location });
  };

  const submitLabel = () =>
    props.mode === "rename"
      ? t("explorer.dialogs.save")
      : t("explorer.dialogs.create");

  const activeError = () => localError() ?? props.error ?? null;

  const handleSubmit = () => {
    if (props.pending) return;
    const status = validateEntryName(draft());
    if (status === "required") {
      localError.set(t("explorer.dialogs.nameRequired"));
      return;
    }
    if (status === "invalid") {
      localError.set(t("explorer.dialogs.nameInvalid"));
      return;
    }
    localError.set(null);
    props.onSubmit(draft().trim());
  };

  return (
    <Dialog
      testID="explorer-entry-dialog"
      open={props.open}
      accessibilityLabel={title()}
      accessibilityDescription={description()}
      onOpenChange={({ open }) => {
        if (!open) props.onOpenChange(false);
      }}
    >
      <View class="gap-4 p-4">
        <View class="gap-1">
          <Text role="header" class="text-base font-semibold text-foreground">
            {title()}
          </Text>
          <Text class="text-xs text-muted-foreground">{description()}</Text>
        </View>

        <Field
          label={t("explorer.dialogs.nameLabel")}
          error={activeError()}
        >
          <Input
            testID="explorer-entry-name-input"
            value={draft()}
            placeholder={t("explorer.dialogs.namePlaceholder")}
            accessibilityLabel={t("explorer.dialogs.nameLabel")}
            invalid={Boolean(activeError())}
            disabled={Boolean(props.pending)}
            onChange={({ value }) => {
              draft.set(value);
              if (localError()) localError.set(null);
            }}
            onSubmit={handleSubmit}
          />
        </Field>

        <Separator />

        <View class="flex-row items-center justify-end gap-2">
          <Button
            testID="explorer-entry-cancel-btn"
            variant="outline"
            size="sm"
            disabled={Boolean(props.pending)}
            onPress={() => props.onOpenChange(false)}
          >
            {t("explorer.dialogs.cancel")}
          </Button>
          <Button
            testID="explorer-entry-submit-btn"
            variant="primary"
            size="sm"
            loading={Boolean(props.pending)}
            disabled={Boolean(props.pending)}
            onPress={handleSubmit}
          >
            {submitLabel()}
          </Button>
        </View>
      </View>
    </Dialog>
  );
}

export interface UploadFileDialogProps {
  open: boolean;
  pending?: boolean;
  error?: string | null;
  onOpenChange: (open: boolean) => void;
  onSubmit: (fileName: string, mimeType: string, bytes: Uint8Array) => void;
}

/**
 * Cross-platform upload `Dialog` that encodes payload bytes and streams them
 * through `HostApi.fileUpload` in sequential `256 KiB` binary chunks.
 */
export function UploadFileDialog(props: UploadFileDialogProps): JSX.Element {
  const fileName = signal("");
  const content = signal("");
  const localError = signal<string | null>(null);

  effect(() => {
    if (!props.open) return;
    let cancelled = false;
    void Promise.resolve().then(() => {
      if (cancelled) return;
      fileName.set("");
      content.set("");
      localError.set(null);
    });
    return () => {
      cancelled = true;
    };
  });

  const activeError = () => localError() ?? props.error ?? null;
  const chunkInfo = () => {
    const bytes = encodeUtf8Bytes(content());
    return {
      size: bytes.byteLength,
      chunks: computeUploadChunkCount(bytes.byteLength),
    };
  };

  const handleSubmit = () => {
    if (props.pending) return;
    const cleanName = fileName().trim();
    if (validateUploadFileName(cleanName) !== "ok") {
      localError.set(t("explorer.dialogs.uploadInvalidName"));
      return;
    }
    const bytes = encodeUtf8Bytes(content());
    if (bytes.byteLength > EXPLORER_MAX_UPLOAD_BYTES) {
      localError.set(t("explorer.dialogs.uploadTooLarge"));
      return;
    }
    localError.set(null);
    props.onSubmit(cleanName, "text/plain; charset=utf-8", bytes);
  };

  return (
    <Dialog
      testID="explorer-upload-dialog"
      open={props.open}
      accessibilityLabel={t("explorer.dialogs.uploadTitle")}
      accessibilityDescription={t("explorer.dialogs.uploadDesc")}
      onOpenChange={({ open }) => {
        if (!open) props.onOpenChange(false);
      }}
    >
      <View class="gap-4 p-4">
        <View class="gap-1">
          <Text role="header" class="text-base font-semibold text-foreground">
            {t("explorer.dialogs.uploadTitle")}
          </Text>
          <Text class="text-xs text-muted-foreground">
            {t("explorer.dialogs.uploadDesc")}
          </Text>
        </View>

        <Field
          label={t("explorer.dialogs.uploadFileNameLabel")}
          error={activeError()}
        >
          <Input
            testID="explorer-upload-name-input"
            value={fileName()}
            placeholder={t("explorer.dialogs.uploadFileNamePlaceholder")}
            accessibilityLabel={t("explorer.dialogs.uploadFileNameLabel")}
            invalid={Boolean(activeError())}
            disabled={Boolean(props.pending)}
            onChange={({ value }) => {
              fileName.set(value);
              if (localError()) localError.set(null);
            }}
          />
        </Field>

        <Field label={t("explorer.dialogs.uploadContentLabel")}>
          <Textarea
            testID="explorer-upload-content-input"
            value={content()}
            placeholder={t("explorer.dialogs.uploadContentPlaceholder")}
            accessibilityLabel={t("explorer.dialogs.uploadContentLabel")}
            disabled={Boolean(props.pending)}
            onChange={({ value }) => content.set(value)}
          />
        </Field>

        <Text class="text-xs text-muted-foreground tabular-nums">
          {`${chunkInfo().size} B · ${chunkInfo().chunks} × 256 KiB`}
        </Text>

        <Separator />

        <View class="flex-row items-center justify-end gap-2">
          <Button
            testID="explorer-upload-cancel-btn"
            variant="outline"
            size="sm"
            disabled={Boolean(props.pending)}
            onPress={() => props.onOpenChange(false)}
          >
            {t("explorer.dialogs.cancel")}
          </Button>
          <Button
            testID="explorer-upload-submit-btn"
            variant="primary"
            size="sm"
            loading={Boolean(props.pending)}
            disabled={Boolean(props.pending)}
            onPress={handleSubmit}
          >
            {t("explorer.dialogs.uploadSubmit")}
          </Button>
        </View>
      </View>
    </Dialog>
  );
}

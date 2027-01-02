import { t } from "nsh/i18n";
import type { HostApi } from "lyrel-native";
import type { SerializedPluginAttachmentDescriptor } from "../plugins";
import type { RichEditorPastedFiles } from "../ui";
import {
  buildSafeImageDataUrl,
  createForkChatHistoryAttachment,
  encodeBytesToBase64,
  readLocalUriAttachment,
  validateFileAttachment,
  validateImageAttachment,
  type ComposerAttachment,
} from "./attachments";

/** Infers a safe MIME type from a filename extension for local drop/paste fallbacks. */
export function inferMimeTypeFromName(filename: string): string {
  const ext = filename.split(".").pop()?.toLowerCase() ?? "";
  switch (ext) {
    case "png":
      return "image/png";
    case "jpg":
    case "jpeg":
      return "image/jpeg";
    case "gif":
      return "image/gif";
    case "webp":
      return "image/webp";
    case "bmp":
      return "image/bmp";
    case "svg":
      return "image/svg+xml";
    case "pdf":
      return "application/pdf";
    case "json":
      return "application/json";
    case "md":
      return "text/markdown";
    case "txt":
    case "log":
      return "text/plain";
    case "ts":
    case "tsx":
    case "js":
    case "jsx":
    case "rs":
    case "py":
    case "toml":
    case "yml":
    case "yaml":
      return "text/plain";
    default:
      return "application/octet-stream";
  }
}

export interface AttachmentUploaderDeps {
  getApi(): HostApi | null;
  isReadonly(): boolean;
  getAttachments(): readonly ComposerAttachment[];
  setAttachments(next: ComposerAttachment[]): void;
  persistAttachments(next: ComposerAttachment[]): void;
  markLocalEdit(): void;
  setError(message: string | null): void;
}

export interface AttachmentUploader {
  attachAndUploadFile(input: {
    name: string;
    mimeType: string;
    bytes: Uint8Array;
    dataUrl?: string;
  }): Promise<void>;
  attachFromLocalUriOrPath(uriOrPath: string): Promise<void>;
  handlePasteFiles(evt: { paste: RichEditorPastedFiles }): Promise<void>;
  handleFileDrop(evt: {
    uris: string[];
    files: Array<{
      file: File | null;
      name: string;
      type: string;
      size: number;
      status: "read" | "tooLarge";
    }>;
  }): Promise<void>;
  handleDrop(evt: { value: unknown }): void;
  removeAttachment(attachmentId: string): void;
  addForkHistory(input: {
    sourceAgentId: string;
    messageCount: number;
    summary: string;
    label?: string;
  }): void;
  attachPluginAttachment(attachment: SerializedPluginAttachmentDescriptor): void;
}

/** Coordinates attachment validation, raster preview encoding, local URI reads, and daemon uploads. */
export function createAttachmentUploader(
  deps: AttachmentUploaderDeps,
): AttachmentUploader {
  const commitAttachments = (next: ComposerAttachment[]) => {
    deps.setAttachments(next);
    deps.persistAttachments(next);
  };

  const attachAndUploadFile: AttachmentUploader["attachAndUploadFile"] = async (input) => {
    deps.markLocalEdit();
    const isImage = input.mimeType.trim().toLowerCase().startsWith("image/");
    const validation = isImage
      ? validateImageAttachment({
          name: input.name,
          mimeType: input.mimeType,
          sizeBytes: input.bytes.byteLength,
        })
      : validateFileAttachment({
          name: input.name,
          mimeType: input.mimeType,
          sizeBytes: input.bytes.byteLength,
        });

    if (!validation.ok) {
      deps.setError(validation.message);
      return;
    }

    const previewDataUrl =
      input.dataUrl ??
      (isImage && input.bytes.byteLength <= 4 * 1024 * 1024
        ? buildSafeImageDataUrl(input.mimeType, encodeBytesToBase64(input.bytes))
        : undefined);

    const tempId = `att_${Date.now()}_${Math.floor(Math.random() * 10000)}`;
    const pendingChip: ComposerAttachment = {
      id: tempId,
      kind: isImage ? "image" : "file",
      label: input.name,
      mimeType: input.mimeType,
      sizeBytes: input.bytes.byteLength,
      dataUrl: previewDataUrl,
      status: "uploading",
    };

    commitAttachments([...deps.getAttachments(), pendingChip]);
    deps.setError(null);

    const api = deps.getApi();
    if (!api) {
      const updated = deps.getAttachments().map((a) =>
        a.id === tempId
          ? { ...a, status: "error" as const, error: t("composer.disconnected") }
          : a,
      );
      commitAttachments(updated);
      deps.setError(t("composer.disconnected"));
      return;
    }

    try {
      const resp = (await api.uploadAttachment(
        input.name,
        input.mimeType,
        input.bytes,
      )) as {
        payload?: { uploadId?: string; storedPath?: string; size?: number };
      };
      const uploadId = resp?.payload?.uploadId;
      const storedPath = resp?.payload?.storedPath;
      const updated = deps.getAttachments().map((a) =>
        a.id === tempId
          ? {
              ...a,
              status: "uploaded" as const,
              uploadId,
              storedPath,
            }
          : a,
      );
      commitAttachments(updated);
    } catch (err) {
      const msg = String(err);
      const updated = deps.getAttachments().map((a) =>
        a.id === tempId ? { ...a, status: "error" as const, error: msg } : a,
      );
      commitAttachments(updated);
      deps.setError(msg);
    }
  };

  const attachFromLocalUriOrPath: AttachmentUploader["attachFromLocalUriOrPath"] = async (
    uriOrPath,
  ) => {
    const trimmed = uriOrPath.trim();
    if (!trimmed) return;
    const api = deps.getApi();
    if (api && typeof api.readLocalFileBytes === "function") {
      try {
        const prepared = await readLocalUriAttachment(api, trimmed);
        await attachAndUploadFile(prepared);
        return;
      } catch (err) {
        deps.setError(String(err));
        return;
      }
    }
    try {
      const fsPromises = await import("fs/promises");
      const localPath = trimmed.startsWith("file://")
        ? decodeURIComponent(
            trimmed.replace(/^file:\/\/\/?/i, (m) =>
              m.length === 8 && /^[A-Za-z]:/.test(trimmed.slice(8)) ? "" : "/",
            ),
          )
        : trimmed;
      const rawBytes = await fsPromises.readFile(localPath);
      const bytes = rawBytes instanceof Uint8Array ? rawBytes : new Uint8Array(rawBytes);
      const name = localPath.split(/[\\/]/).pop() ?? "file";
      await attachAndUploadFile({
        name,
        mimeType: inferMimeTypeFromName(name),
        bytes,
      });
    } catch (err) {
      deps.setError(api ? String(err) : t("composer.disconnected"));
    }
  };

  const handlePasteFiles: AttachmentUploader["handlePasteFiles"] = async ({ paste }) => {
    for (const file of paste.files) {
      await attachAndUploadFile({
        name: file.name,
        mimeType: file.mime,
        bytes: file.data,
      });
    }
    if (Array.isArray(paste.uris)) {
      for (const uri of paste.uris) {
        await attachFromLocalUriOrPath(uri);
      }
    }
    if (paste.tooLarge.length > 0) {
      deps.setError(
        t("composerControls.attachmentPasteTooLarge", { name: paste.tooLarge[0].name }),
      );
    }
  };

  const handleFileDrop: AttachmentUploader["handleFileDrop"] = async (evt) => {
    if (deps.isReadonly()) return;
    if (Array.isArray(evt.uris) && evt.uris.length > 0) {
      for (const uri of evt.uris) {
        await attachFromLocalUriOrPath(uri);
      }
      return;
    }
    if (Array.isArray(evt.files) && evt.files.length > 0) {
      for (const entry of evt.files) {
        if (entry.status === "tooLarge") {
          deps.setError(t("composerControls.attachmentPasteTooLarge", { name: entry.name }));
          continue;
        }
        if (entry.file) {
          try {
            const buf = await entry.file.arrayBuffer();
            await attachAndUploadFile({
              name: entry.name || entry.file.name,
              mimeType: entry.type || entry.file.type || inferMimeTypeFromName(entry.name),
              bytes: new Uint8Array(buf),
            });
          } catch (err) {
            deps.setError(String(err));
          }
        }
      }
    }
  };

  const handleDrop: AttachmentUploader["handleDrop"] = (evt) => {
    const val = evt.value;
    if (!val || typeof val !== "object") return;
    const obj = val as Record<string, unknown>;
    if (
      typeof obj.name === "string" &&
      typeof obj.mimeType === "string" &&
      obj.bytes instanceof Uint8Array
    ) {
      void attachAndUploadFile({
        name: obj.name,
        mimeType: obj.mimeType,
        bytes: obj.bytes,
      });
    }
  };

  const removeAttachment = (attachmentId: string) => {
    deps.markLocalEdit();
    commitAttachments(deps.getAttachments().filter((a) => a.id !== attachmentId));
  };

  const addForkHistory: AttachmentUploader["addForkHistory"] = (input) => {
    deps.markLocalEdit();
    const chip = createForkChatHistoryAttachment(input);
    commitAttachments([...deps.getAttachments(), chip]);
  };

  const attachPluginAttachment: AttachmentUploader["attachPluginAttachment"] = (attachment) => {
    deps.markLocalEdit();
    const chip: ComposerAttachment = {
      id: `patt_${Date.now()}_${Math.floor(Math.random() * 10000)}`,
      kind: attachment.content !== undefined ? "text_snippet" : "file",
      label: attachment.label,
      mimeType: attachment.mimeType,
      sizeBytes: attachment.sizeBytes,
      status: "ready",
      content: attachment.content,
      metadata: attachment.metadata,
    };
    commitAttachments([...deps.getAttachments(), chip]);
  };

  return {
    attachAndUploadFile,
    attachFromLocalUriOrPath,
    handlePasteFiles,
    handleFileDrop,
    handleDrop,
    removeAttachment,
    addForkHistory,
    attachPluginAttachment,
  };
}

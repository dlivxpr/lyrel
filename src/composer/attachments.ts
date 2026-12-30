import type { IconName } from "../ui";

/** Slice 1 active attachment kinds rendered inside the horizontal `AttachmentTray`. */
export type Slice1AttachmentKind = "file" | "image" | "text_snippet" | "chat_history";

/** Reserved extension attachment kinds for future Forge, Review annotations, and Plugin sources. */
export type FutureAttachmentKind = "forge" | "review_annotation" | "plugin";

export type AttachmentKind = Slice1AttachmentKind | FutureAttachmentKind;

export type AttachmentStatus = "ready" | "uploading" | "uploaded" | "error";

/** Serializable icon contract shared by Slice 1 and future extension attachment sources. */
export interface AttachmentIconContract {
  readonly kind: AttachmentKind;
  readonly iconName: IconName;
  readonly label: string;
  readonly metadata?: Readonly<Record<string, unknown>>;
}

/** Canonical attachment item held in draft state and rendered by `AttachmentTray`. */
export interface ComposerAttachment {
  readonly id: string;
  readonly kind: AttachmentKind;
  readonly label: string;
  readonly mimeType?: string;
  readonly sizeBytes: number;
  readonly status: AttachmentStatus;
  /** Optional inline content for `text_snippet` or `chat_history` summaries. */
  readonly content?: string;
  /** Optional raster preview URL (`data:image/*` or local proxy URL) for image thumbnails/lightbox. */
  readonly dataUrl?: string;
  /** Daemon upload identifier returned by binary `file-transfer` (`0x10..=0x12`). */
  readonly uploadId?: string;
  /** Daemon stored path returned by binary `file-transfer`. */
  readonly storedPath?: string;
  /** Optional error message when validation or upload fails. */
  readonly error?: string;
  /** Optional serializable source metadata (e.g. `lineCount`, `sourceAgentId`, Forge ref). */
  readonly metadata?: Readonly<Record<string, unknown>>;
}

/** Extension interface reserved for Forge, Review annotations, and Plugin attachment sources. */
export interface AttachmentSourceExtension {
  readonly kind: AttachmentKind;
  readonly iconName: IconName;
  readonly displayName: () => string;
  readonly serializeForPrompt: (attachment: ComposerAttachment) => Record<string, unknown>;
}

export const DEFAULT_MAX_IMAGE_BYTES = 10 * 1024 * 1024;
export const DEFAULT_MAX_FILE_BYTES = 25 * 1024 * 1024;
export const LONG_PASTE_FOLD_CHAR_THRESHOLD = 1_200;
export const LONG_PASTE_FOLD_LINE_THRESHOLD = 24;

/** Allowed safe raster image MIME types (explicitly excludes `image/svg+xml`). */
export const ALLOWED_IMAGE_MIME_TYPES = new Set([
  "image/png",
  "image/jpeg",
  "image/jpg",
  "image/webp",
  "image/gif",
  "image/bmp",
]);

export type AttachmentValidationErrorCode =
  | "empty_file"
  | "invalid_mime"
  | "file_too_large";

export type AttachmentValidationResult =
  | { readonly ok: true }
  | {
      readonly ok: false;
      readonly code: AttachmentValidationErrorCode;
      readonly message: string;
    };

const extensionRegistry = new Map<AttachmentKind, AttachmentSourceExtension>();
let attachmentSeq = 1;

function nextAttachmentId(prefix: string): string {
  attachmentSeq += 1;
  return `${prefix}_${Date.now()}_${attachmentSeq}`;
}

export function registerAttachmentSourceExtension(ext: AttachmentSourceExtension): void {
  extensionRegistry.set(ext.kind, ext);
}

export function resolveAttachmentSourceExtension(
  kind: AttachmentKind,
): AttachmentSourceExtension | undefined {
  return extensionRegistry.get(kind);
}

export function validateImageAttachment(
  input: { name: string; mimeType: string; sizeBytes: number },
  limits?: { maxImageBytes?: number },
): AttachmentValidationResult {
  const maxBytes = limits?.maxImageBytes ?? DEFAULT_MAX_IMAGE_BYTES;
  const normalizedMime = input.mimeType.trim().toLowerCase();
  if (!ALLOWED_IMAGE_MIME_TYPES.has(normalizedMime)) {
    return {
      ok: false,
      code: "invalid_mime",
      message: `Unsupported image MIME type: ${input.mimeType || "unknown"}`,
    };
  }
  if (input.sizeBytes <= 0) {
    return {
      ok: false,
      code: "empty_file",
      message: `Image "${input.name}" is empty`,
    };
  }
  if (input.sizeBytes > maxBytes) {
    return {
      ok: false,
      code: "file_too_large",
      message: `Image "${input.name}" exceeds ${formatByteSize(maxBytes)} limit`,
    };
  }
  return { ok: true };
}

export function validateFileAttachment(
  input: { name: string; mimeType: string; sizeBytes: number },
  limits?: { maxFileBytes?: number },
): AttachmentValidationResult {
  const maxBytes = limits?.maxFileBytes ?? DEFAULT_MAX_FILE_BYTES;
  if (input.sizeBytes <= 0) {
    return {
      ok: false,
      code: "empty_file",
      message: `File "${input.name}" is empty`,
    };
  }
  if (input.sizeBytes > maxBytes) {
    return {
      ok: false,
      code: "file_too_large",
      message: `File "${input.name}" exceeds ${formatByteSize(maxBytes)} limit`,
    };
  }
  return { ok: true };
}

export function shouldFoldLongPaste(
  text: string,
  thresholds?: { charThreshold?: number; lineThreshold?: number },
): boolean {
  const charThreshold = thresholds?.charThreshold ?? LONG_PASTE_FOLD_CHAR_THRESHOLD;
  const lineThreshold = thresholds?.lineThreshold ?? LONG_PASTE_FOLD_LINE_THRESHOLD;
  if (text.length > charThreshold) return true;
  const lineCount = text.split(/\r\n|\r|\n/).length;
  return lineCount > lineThreshold;
}

export function foldLongPasteToAttachment(
  text: string,
  label?: string,
): ComposerAttachment {
  const lineCount = text.split(/\r\n|\r|\n/).length;
  const charCount = text.length;
  const byteLen = utf8ByteLength(text);
  return {
    id: nextAttachmentId("snip"),
    kind: "text_snippet",
    label: label ?? `Pasted snippet (${lineCount} lines)`,
    mimeType: "text/plain",
    sizeBytes: byteLen,
    status: "ready",
    content: text,
    metadata: {
      lineCount,
      charCount,
      foldedFromPaste: true,
    },
  };
}

export function createForkChatHistoryAttachment(input: {
  sourceAgentId: string;
  messageCount: number;
  summary: string;
  label?: string;
}): ComposerAttachment {
  const byteLen = utf8ByteLength(input.summary);
  return {
    id: nextAttachmentId("hist"),
    kind: "chat_history",
    label: input.label ?? `Fork history (${input.messageCount} msgs)`,
    mimeType: "application/json",
    sizeBytes: byteLen,
    status: "ready",
    content: input.summary,
    metadata: {
      sourceAgentId: input.sourceAgentId,
      messageCount: input.messageCount,
    },
  };
}

export function attachmentIconContract(
  attachment: ComposerAttachment,
): AttachmentIconContract {
  const registered = extensionRegistry.get(attachment.kind);
  if (registered) {
    return {
      kind: attachment.kind,
      iconName: registered.iconName,
      label: attachment.label,
      metadata: attachment.metadata,
    };
  }
  switch (attachment.kind) {
    case "file":
      return { kind: "file", iconName: "file", label: attachment.label, metadata: attachment.metadata };
    case "image":
      return { kind: "image", iconName: "eye", label: attachment.label, metadata: attachment.metadata };
    case "text_snippet":
      return {
        kind: "text_snippet",
        iconName: "copy",
        label: attachment.label,
        metadata: attachment.metadata,
      };
    case "chat_history":
      return {
        kind: "chat_history",
        iconName: "git-branch",
        label: attachment.label,
        metadata: attachment.metadata,
      };
    case "forge":
      return {
        kind: "forge",
        iconName: "external-link",
        label: attachment.label,
        metadata: attachment.metadata,
      };
    case "review_annotation":
      return {
        kind: "review_annotation",
        iconName: "info",
        label: attachment.label,
        metadata: attachment.metadata,
      };
    case "plugin":
      return {
        kind: "plugin",
        iconName: "sparkles",
        label: attachment.label,
        metadata: attachment.metadata,
      };
  }
}

export function toDaemonAttachments(
  attachments: readonly ComposerAttachment[],
): Array<Record<string, unknown>> {
  const out: Array<Record<string, unknown>> = [];
  for (const att of attachments) {
    if (att.status === "error" || att.status === "uploading") continue;
    const ext = extensionRegistry.get(att.kind);
    if (ext) {
      out.push(ext.serializeForPrompt(att));
      continue;
    }
    if (att.kind === "file" || att.kind === "image") {
      out.push({
        type: att.kind,
        name: att.label,
        mimeType: att.mimeType ?? "application/octet-stream",
        size: att.sizeBytes,
        uploadId: att.uploadId,
        storedPath: att.storedPath,
      });
    } else if (att.kind === "text_snippet") {
      out.push({
        type: "text_snippet",
        name: att.label,
        mimeType: att.mimeType ?? "text/plain",
        text: att.content ?? "",
        metadata: att.metadata ?? {},
      });
    } else if (att.kind === "chat_history") {
      out.push({
        type: "chat_history",
        name: att.label,
        summary: att.content ?? "",
        metadata: att.metadata ?? {},
      });
    }
  }
  return out;
}

export function formatByteSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

function utf8ByteLength(text: string): number {
  let bytes = 0;
  for (let i = 0; i < text.length; i++) {
    const code = text.charCodeAt(i);
    if (code < 0x80) bytes += 1;
    else if (code < 0x800) bytes += 2;
    else if (code >= 0xd800 && code <= 0xdbff) {
      bytes += 4;
      i += 1;
    } else bytes += 3;
  }
  return bytes;
}

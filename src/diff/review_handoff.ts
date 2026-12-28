/**
 * Packages workspace-scoped inline Review draft comments (`code_workflow_store`)
 * into a structured `review_annotation` **Attachment** pushed into both
 * `code_workflow_store` (strictly keyed by `workspaceId`) and `draftStore`
 * (consumed by `RichComposer` and its `AttachmentTray`).
 */
import {
  registerAttachmentSourceExtension,
  type ComposerAttachment,
} from "../composer/attachments";
import { draftStore, makeDraftKey } from "../composer/draft_store";
import {
  addComposerAttachment,
  getComposerDraft,
  getReviewDrafts,
  removeComposerAttachment,
  type ComposerDraftAttachment,
  type ReviewDraftComment,
} from "../store/code_workflow_store";

export const REVIEW_ATTACHMENT_KIND = "review_annotation" as const;

let extensionRegistered = false;

/** Registers the `"review_annotation"` serializer in the Composer extension registry. */
export function ensureReviewAnnotationExtension(): void {
  if (extensionRegistered) return;
  registerAttachmentSourceExtension({
    kind: REVIEW_ATTACHMENT_KIND,
    iconName: "info",
    displayName: () => "Review",
    serializeForPrompt: (attachment) => ({
      type: REVIEW_ATTACHMENT_KIND,
      name: attachment.label,
      mimeType: attachment.mimeType ?? "text/markdown",
      markdown: attachment.content ?? "",
      commentCount:
        typeof attachment.metadata?.commentCount === "number"
          ? attachment.metadata.commentCount
          : 0,
      fileCount:
        typeof attachment.metadata?.fileCount === "number"
          ? attachment.metadata.fileCount
          : 0,
      metadata: attachment.metadata ?? {},
    }),
  });
  extensionRegistered = true;
}

function utf8ByteLength(text: string): number {
  let bytes = 0;
  for (let i = 0; i < text.length; i += 1) {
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

function normalizePath(path: string): string {
  return path.trim().replace(/\\/g, "/").replace(/^\/+/, "");
}

function sortReviewComments(
  comments: readonly ReviewDraftComment[],
): ReviewDraftComment[] {
  return [...comments].sort((a, b) => {
    const fileCmp = normalizePath(a.filePath).localeCompare(normalizePath(b.filePath));
    if (fileCmp !== 0) return fileCmp;
    if (a.lineNumber !== b.lineNumber) return a.lineNumber - b.lineNumber;
    if (a.side !== b.side) return a.side === "old" ? -1 : 1;
    return a.createdAt - b.createdAt;
  });
}

function stableDigest(input: string): string {
  let hash = 2166136261;
  for (let i = 0; i < input.length; i += 1) {
    hash ^= input.charCodeAt(i);
    hash = Math.imul(hash, 16777619);
  }
  return (hash >>> 0).toString(16).padStart(8, "0");
}

/** Formats review draft comments into deterministic, agent-ready Markdown. */
export function formatReviewDraftsMarkdown(
  comments: readonly ReviewDraftComment[],
): string {
  if (comments.length === 0) return "";
  const sorted = sortReviewComments(comments);
  const grouped = new Map<string, ReviewDraftComment[]>();
  for (const comment of sorted) {
    const key = normalizePath(comment.filePath);
    const list = grouped.get(key) ?? [];
    list.push(comment);
    grouped.set(key, list);
  }

  const fileCount = grouped.size;
  const commentLabel = sorted.length === 1 ? "review comment" : "review comments";
  const fileLabel = fileCount === 1 ? "file" : "files";
  const lines: string[] = [
    `## Code Review Drafts (${sorted.length} ${commentLabel} across ${fileCount} ${fileLabel})`,
    "",
  ];

  for (const [filePath, fileComments] of grouped.entries()) {
    lines.push(`### \`${filePath}\``);
    for (const c of fileComments) {
      const body = c.body.trim().replace(/\r\n/g, "\n");
      const indented = body.replace(/\n/g, "\n  ");
      lines.push(`- **${c.side} L${c.lineNumber}**: ${indented}`);
    }
    lines.push("");
  }

  return lines.join("\n").trimEnd();
}

/** Result returned after packaging workspace review drafts into the Composer. */
export interface PackagedReviewBundle {
  readonly workspaceId: string;
  readonly attachment: ComposerAttachment;
  readonly draftAttachment: ComposerDraftAttachment;
  readonly commentCount: number;
  readonly fileCount: number;
  readonly filePaths: readonly string[];
  readonly markdown: string;
}

/**
 * Builds a structured `review_annotation` attachment bundle from review drafts.
 * Returns `null` when `comments` is empty.
 */
export function buildReviewDraftAttachment(
  workspaceId: string,
  comments: readonly ReviewDraftComment[],
  labelOverride?: string,
): PackagedReviewBundle | null {
  if (comments.length === 0) return null;
  const sorted = sortReviewComments(comments);
  const filePaths = Array.from(
    new Set(sorted.map((c) => normalizePath(c.filePath))),
  );
  const markdown = formatReviewDraftsMarkdown(sorted);
  const digest = stableDigest(
    `${workspaceId}:${sorted.map((c) => `${c.id}@${c.updatedAt}`).join("|")}`,
  );
  const id = `review_${workspaceId}_${digest}`;
  const commentCount = sorted.length;
  const fileCount = filePaths.length;
  const label =
    labelOverride ??
    `Review (${commentCount} ${commentCount === 1 ? "comment" : "comments"})`;

  const metadata = {
    workspaceId,
    commentCount,
    fileCount,
    filePaths,
    comments: sorted.map((c) => ({
      id: c.id,
      filePath: normalizePath(c.filePath),
      side: c.side,
      lineNumber: c.lineNumber,
      body: c.body,
    })),
  };

  const attachment: ComposerAttachment = {
    id,
    kind: REVIEW_ATTACHMENT_KIND,
    label,
    mimeType: "text/markdown",
    sizeBytes: utf8ByteLength(markdown),
    status: "ready",
    content: markdown,
    metadata,
  };

  const draftAttachment: ComposerDraftAttachment = {
    id,
    kind: REVIEW_ATTACHMENT_KIND,
    label,
    payload: {
      markdown,
      ...metadata,
    },
  };

  return {
    workspaceId,
    attachment,
    draftAttachment,
    commentCount,
    fileCount,
    filePaths,
    markdown,
  };
}

export interface PackageReviewDraftsOptions {
  /** Authoritative workspace owning the review drafts. */
  readonly workspaceId: string;
  /** Target Composer agent/draft key within `workspaceId` (for `draftStore` sync). */
  readonly agentOrDraftId?: string;
  /** Optional localized chip label override. */
  readonly label?: string;
  /** Replaces any prior `review_annotation` bundle for the same workspace (default `true`). */
  readonly replacePrevious?: boolean;
}

/**
 * Converts all inline Review drafts stored under `workspaceId` into a structured
 * **Attachment** pushed into `code_workflow_store` (strictly scoped to `workspaceId`)
 * and optionally synced into `RichComposer`'s `draftStore`.
 */
export function packageReviewDraftsToComposer(
  options: PackageReviewDraftsOptions,
): PackagedReviewBundle | null {
  ensureReviewAnnotationExtension();
  const drafts = getReviewDrafts(options.workspaceId);
  const bundle = buildReviewDraftAttachment(
    options.workspaceId,
    drafts,
    options.label,
  );
  if (!bundle) return null;

  const replacePrevious = options.replacePrevious ?? true;

  // 1. Update Workspace-owned store (`code_workflow_store`), strictly per workspaceId.
  if (replacePrevious) {
    const existing = getComposerDraft(options.workspaceId).attachments;
    for (const att of existing) {
      if (att.kind === REVIEW_ATTACHMENT_KIND) {
        removeComposerAttachment(options.workspaceId, att.id);
      }
    }
  }
  addComposerAttachment(options.workspaceId, bundle.draftAttachment);

  // 2. Require an explicit target Composer draft/agent ID so review drafts are never reported
  // as delivered when no real Composer receives them (STD-06 / SPC-08).
  if (!options.agentOrDraftId || !options.agentOrDraftId.trim()) {
    return null;
  }

  const key = makeDraftKey(options.workspaceId, options.agentOrDraftId);
  const current = draftStore.getDraft(key).attachments;
  const filtered = replacePrevious
    ? current.filter((a) => {
        const metaWs = a.metadata?.workspaceId;
        return !(a.kind === REVIEW_ATTACHMENT_KIND && metaWs === options.workspaceId);
      })
    : current;
  const next = filtered.some((a) => a.id === bundle.attachment.id)
    ? filtered
    : [...filtered, bundle.attachment];
  draftStore.setAttachments(key, next);
  void draftStore.persistToStorage();

  return bundle;
}

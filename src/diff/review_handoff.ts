/**
 * Packages workspace-scoped inline Review draft comments (`code_review_store`)
 * into a structured `review_annotation` **Attachment** pushed into both
 * `code_review_store` (strictly keyed by `workspaceId` review attachment mirror)
 * and `draftStore` (consumed by `RichComposer` and its `AttachmentTray`).
 */
import {
  registerAttachmentSourceExtension,
  type ComposerAttachment,
} from "../composer/attachments";
import { draftStore, makeDraftKey } from "../composer/draft_store";
import {
  addReviewAttachmentMirrorEntry,
  getReviewAttachmentMirror,
  getReviewDrafts,
  removeReviewAttachmentMirrorEntry,
  type ReviewAttachmentMirrorEntry,
  type ReviewDraftComment,
} from "../store/code_review_store";
import { detectLanguageFromPath, normalizeDiffPath } from "./diff_projection";

export const REVIEW_ATTACHMENT_KIND = "review_annotation" as const;
export const DEFAULT_DRAFT_COMPOSER_ID = "draft" as const;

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
  return normalizeDiffPath(path);
}

function chooseCodeFence(text: string): string {
  let maxRun = 2;
  let cur = 0;
  for (let i = 0; i < text.length; i += 1) {
    if (text[i] === "`") {
      cur += 1;
      if (cur > maxRun) maxRun = cur;
    } else {
      cur = 0;
    }
  }
  return "`".repeat(maxRun + 1);
}

/**
 * Resolves the target Composer key inside `workspaceId`, falling back to a draft
 * target (`draftComposerId` or `"draft"`) before the first Agent session exists.
 */
export function resolveReviewComposerTarget(
  agentOrDraftId?: string | null,
  draftComposerId?: string | null,
): string {
  const explicit = agentOrDraftId?.trim();
  if (explicit) return explicit;
  const draft = draftComposerId?.trim();
  if (draft) return draft;
  return DEFAULT_DRAFT_COMPOSER_ID;
}

export interface DiffSelectionSnippetInput {
  readonly filePath: string;
  readonly side?: "old" | "new";
  readonly startLine: number;
  readonly endLine: number;
  readonly text: string;
  readonly language?: string | null;
}

/** Formats selected diff lines into a fenced Markdown code context snippet for the Composer. */
export function formatDiffSelectionSnippet(
  input: DiffSelectionSnippetInput,
): string {
  const filePath = normalizePath(input.filePath) || "diff";
  const start = Math.max(1, Math.min(input.startLine, input.endLine));
  const end = Math.max(start, Math.max(input.startLine, input.endLine));
  const lineRange = start === end ? `L${start}` : `L${start}-${end}`;
  const sideLabel = input.side ? ` (${input.side} ${lineRange})` : ` (${lineRange})`;
  const lang = input.language ?? detectLanguageFromPath(filePath) ?? "";
  const body = input.text.replace(/\r\n/g, "\n").replace(/\n+$/, "");
  const fence = chooseCodeFence(body);

  return [`### \`${filePath}\`${sideLabel}`, `${fence}${lang}`, body, fence].join("\n");
}

export interface FileDiffHandoffInput {
  readonly filePath: string;
  readonly patch: string;
  readonly change?: string;
  readonly additions?: number;
  readonly deletions?: number;
}

/** Formats an entire file's unified diff into a fenced Markdown diff block for the Composer. */
export function formatFileDiffHandoff(input: FileDiffHandoffInput): string {
  const filePath = normalizePath(input.filePath) || "diff";
  const statParts: string[] = [];
  if (input.change) statParts.push(input.change);
  if (
    typeof input.additions === "number" ||
    typeof input.deletions === "number"
  ) {
    statParts.push(`+${input.additions ?? 0} / -${input.deletions ?? 0}`);
  }
  const suffix = statParts.length > 0 ? ` (${statParts.join(", ")})` : "";
  const body = input.patch.replace(/\r\n/g, "\n").trimEnd();
  const fence = chooseCodeFence(body);

  return [`### Diff: \`${filePath}\`${suffix}`, `${fence}diff`, body, fence].join("\n");
}

export interface DiffComposerHandoff {
  readonly kind: "review_comments" | "diff_selection" | "file_diff";
  readonly workspaceId: string;
  readonly targetId: string;
  readonly isDraftTarget: boolean;
  readonly markdown: string;
  readonly filePath?: string;
  readonly side?: "old" | "new";
  readonly startLine?: number;
  readonly endLine?: number;
  readonly attachment: ComposerAttachment;
  readonly draftAttachment: ReviewAttachmentMirrorEntry;
}

export interface PackageDiffSnippetOptions {
  readonly workspaceId: string;
  readonly agentOrDraftId?: string | null;
  readonly draftComposerId?: string | null;
  readonly kind: "diff_selection" | "file_diff";
  readonly filePath: string;
  readonly side?: "old" | "new";
  readonly startLine?: number;
  readonly endLine?: number;
  readonly markdown: string;
  readonly label?: string;
}

/**
 * Packages a selected diff snippet or whole-file diff as a `text_snippet` attachment
 * into `code_workflow_store` and `draftStore`, supporting `draft` targets when no
 * active agent exists yet.
 */
export function packageDiffSnippetToComposer(
  options: PackageDiffSnippetOptions,
): DiffComposerHandoff {
  const filePath = normalizePath(options.filePath) || "diff";
  const targetId = resolveReviewComposerTarget(
    options.agentOrDraftId,
    options.draftComposerId,
  );
  const isDraftTarget = !options.agentOrDraftId?.trim();
  const lineSuffix =
    typeof options.startLine === "number"
      ? typeof options.endLine === "number" && options.endLine !== options.startLine
        ? `:L${options.startLine}-${options.endLine}`
        : `:L${options.startLine}`
      : "";
  const label =
    options.label ??
    (options.kind === "file_diff" ? `Diff: ${filePath}` : `${filePath}${lineSuffix}`);
  const digest = stableDigest(
    `${options.workspaceId}:${options.kind}:${filePath}:${lineSuffix}:${options.markdown}`,
  );
  const id = `diff_snip_${options.workspaceId}_${digest}`;
  const metadata = {
    workspaceId: options.workspaceId,
    handoffKind: options.kind,
    filePath,
    side: options.side,
    startLine: options.startLine,
    endLine: options.endLine,
    targetId,
    isDraftTarget,
  };

  const attachment: ComposerAttachment = {
    id,
    kind: "text_snippet",
    label,
    mimeType: "text/markdown",
    sizeBytes: utf8ByteLength(options.markdown),
    status: "ready",
    content: options.markdown,
    metadata,
  };

  const draftAttachment: ReviewAttachmentMirrorEntry = {
    id,
    kind: "text_snippet",
    label,
    payload: {
      markdown: options.markdown,
      ...metadata,
    },
  };

  addReviewAttachmentMirrorEntry(options.workspaceId, draftAttachment);

  const key = makeDraftKey(options.workspaceId, targetId);
  const current = draftStore.getDraft(key).attachments;
  const next = current.some((a) => a.id === attachment.id)
    ? current
    : [...current, attachment];
  draftStore.setAttachments(key, next);
  void draftStore.persistToStorage();

  return {
    kind: options.kind,
    workspaceId: options.workspaceId,
    targetId,
    isDraftTarget,
    markdown: options.markdown,
    filePath,
    side: options.side,
    startLine: options.startLine,
    endLine: options.endLine,
    attachment,
    draftAttachment,
  };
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
  readonly draftAttachment: ReviewAttachmentMirrorEntry;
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

  const draftAttachment: ReviewAttachmentMirrorEntry = {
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

  // 1. Update Workspace-owned review attachment mirror (`code_review_store`), strictly per workspaceId.
  if (replacePrevious) {
    const existing = getReviewAttachmentMirror(options.workspaceId).attachments;
    for (const att of existing) {
      if (att.kind === REVIEW_ATTACHMENT_KIND) {
        removeReviewAttachmentMirrorEntry(options.workspaceId, att.id);
      }
    }
  }
  addReviewAttachmentMirrorEntry(options.workspaceId, bundle.draftAttachment);

  // 2. Require an explicit target Composer draft/agent ID so review drafts are never reported
  // as delivered when no real Composer receives them.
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

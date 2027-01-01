/**
 * Pure behavioral helpers for `AgentTimeline`, `TimelineCards`, and `BasicComposer`:
 * - Workspace-relative & `path:line(:col)` link interception
 * - Safe inline image URL allowlist (`data:image/*` & local proxy only)
 * - ProseMirror JSON plain-text extraction for `RichEditor`
 * - Scroll anchor adjustment across `wholeTurns` backward prepending & expand/collapse
 * - Consecutive same-kind `ToolCallDetail` collapsible grouping
 * - Permission multi-allow detection, Rewind `unknown` error detection, Fork boundary builder, & turn summaries
 */

import type { TimelineItemDto } from "lyrel-native";
import type {
  TextViewBlock,
  TextViewDocument,
  TextViewImage,
  TextViewInline,
} from "../ui";

export type ParsedTimelineLink =
  | {
      readonly kind: "workspace_file";
      readonly path: string;
      readonly line?: number;
      readonly column?: number;
      readonly rawUrl: string;
    }
  | { readonly kind: "anchor"; readonly anchor: string; readonly rawUrl: string }
  | { readonly kind: "external"; readonly url: string; readonly rawUrl: string }
  | { readonly kind: "blocked"; readonly reason: string; readonly rawUrl: string };

const SAFE_EXTERNAL_SCHEMES = new Set(["http:", "https:", "mailto:"]);
const SAFE_DATA_IMAGE_RE = /^data:image\/(png|jpeg|jpg|gif|webp|bmp);base64,[A-Za-z0-9+/=\s]+$/i;
const LOCAL_PROXY_HOST_RE = /^https?:\/\/(127\.0\.0\.1|localhost|\[::1\])(:\d+)?(\/|$)/i;
const FILE_LOC_RE = /^(.+?):(\d+)(?::(\d+))?$/;

/**
 * Normalizes a relative path and returns `null` if it attempts directory traversal
 * above the workspace root (`..`) or starts with an absolute/drive path.
 */
function normalizeWorkspaceRelativePath(rawPath: string): string | null {
  const slashPath = rawPath.replace(/\\/g, "/");
  if (slashPath.startsWith("/") || /^[A-Za-z]:/.test(slashPath)) {
    return null;
  }
  const parts = slashPath.split("/");
  const stack: string[] = [];
  for (const part of parts) {
    if (!part || part === ".") continue;
    if (part === "..") {
      if (stack.length === 0) return null;
      stack.pop();
      continue;
    }
    stack.push(part);
  }
  return stack.length > 0 ? stack.join("/") : null;
}

/**
 * Parses a link pressed inside `TextView`.
 * Intercepts workspace-relative paths (`README.md`, `./src/app.ts`) and
 * `path:line(:col)` targets (`src/main.rs:42:5`). Rejects unsafe schemes
 * (`javascript:`, `data:`) and traversal escaping the workspace.
 */
export function parseWorkspaceLink(rawUrl: string): ParsedTimelineLink {
  const trimmed = rawUrl.trim();
  if (!trimmed) {
    return { kind: "blocked", reason: "empty_url", rawUrl };
  }
  if (trimmed.startsWith("#")) {
    return { kind: "anchor", anchor: trimmed.slice(1), rawUrl: trimmed };
  }

  // Scheme check (ignore Windows drive-like `c:` which is rejected below anyway).
  const schemeMatch = /^([A-Za-z][A-Za-z0-9+.-]*):/.exec(trimmed);
  if (schemeMatch) {
    const scheme = `${schemeMatch[1].toLowerCase()}:`;
    if (SAFE_EXTERNAL_SCHEMES.has(scheme)) {
      return { kind: "external", url: trimmed, rawUrl: trimmed };
    }
    // Check if it looks like `path:line(:col)` — e.g. `src/main.rs:42:5` does NOT match `^[A-Za-z]+:`
    // because of `/` or `.`. A bare single-word scheme like `javascript:` or `data:` is blocked.
    if (scheme !== "file:") {
      return { kind: "blocked", reason: `unsupported_scheme:${scheme}`, rawUrl: trimmed };
    }
    return { kind: "blocked", reason: "file_scheme_blocked", rawUrl: trimmed };
  }

  // Split optional fragment/query only after checking `:line(:col)`.
  let pathPart = trimmed;
  let line: number | undefined;
  let column: number | undefined;

  const locMatch = FILE_LOC_RE.exec(trimmed);
  if (locMatch) {
    pathPart = locMatch[1];
    line = Number.parseInt(locMatch[2], 10);
    if (locMatch[3] !== undefined) {
      column = Number.parseInt(locMatch[3], 10);
    }
  }

  const normalized = normalizeWorkspaceRelativePath(pathPart);
  if (!normalized) {
    return { kind: "blocked", reason: "path_escapes_workspace", rawUrl: trimmed };
  }

  return {
    kind: "workspace_file",
    path: normalized,
    line,
    column,
    rawUrl: trimmed,
  };
}

/**
 * Formats a parsed workspace file link for human-readable status notices.
 */
export function formatWorkspaceLinkTarget(link: Extract<ParsedTimelineLink, { kind: "workspace_file" }>): string {
  if (link.line !== undefined && link.column !== undefined) {
    return `${link.path}:${link.line}:${link.column}`;
  }
  if (link.line !== undefined) {
    return `${link.path}:${link.line}`;
  }
  return link.path;
}

/**
 * Enforces the safe inline image URL policy:
 * - Allows safe raster `data:image/(png|jpeg|jpg|gif|webp|bmp);base64,...` URLs
 *   (explicitly rejects `data:image/svg+xml`).
 * - Allows local daemon proxy URLs (`/api/files/...`, `http://127.0.0.1:...`,
 *   `http://localhost:...`, `http://[::1]:...`).
 * - Blocks all untrusted remote `http(s)://` URLs.
 */
export function isSafeInlineImageUrl(rawSrc: string): boolean {
  const src = rawSrc.trim();
  if (!src) return false;
  if (SAFE_DATA_IMAGE_RE.test(src)) return true;
  if (src.startsWith("/api/files/")) return true;
  if (LOCAL_PROXY_HOST_RE.test(src)) return true;
  return false;
}

/** Presentation mode for an image rendered inside `AgentTimeline`'s `TextView`. */
export type TimelineImagePresentation = "inline" | "block";

function isNonWhitespaceInline(node: TextViewInline): boolean {
  return !(node.type === "text" && node.text.trim().length === 0);
}

function unwrapLoneImageNode(nodes: readonly TextViewInline[]): TextViewImage | null {
  const meaningful = nodes.filter(isNonWhitespaceInline);
  if (meaningful.length !== 1) return null;
  const sole = meaningful[0];
  if (sole.type === "image") return sole;
  if (sole.type === "link") {
    const inner = sole.content.filter(isNonWhitespaceInline);
    if (inner.length === 1 && inner[0].type === "image") {
      return inner[0];
    }
  }
  return null;
}

function recordImageLayout(
  layouts: Map<string, TimelineImagePresentation>,
  src: string,
  kind: TimelineImagePresentation,
): void {
  // If any occurrence of a URL in the same markdown body is inline, prefer inline.
  if (layouts.get(src) === "inline") return;
  layouts.set(src, kind);
}

function collectInlineImages(
  nodes: readonly TextViewInline[],
  layouts: Map<string, TimelineImagePresentation>,
  kind: TimelineImagePresentation,
): void {
  for (const node of nodes) {
    if (node.type === "image") {
      recordImageLayout(layouts, node.src, kind);
      continue;
    }
    if ("content" in node && Array.isArray(node.content)) {
      collectInlineImages(node.content, layouts, kind);
    }
    if (node.type === "custom" && Array.isArray(node.children)) {
      collectBlockImages(node.children, layouts);
    }
  }
}

function collectBlockImages(
  blocks: readonly TextViewBlock[],
  layouts: Map<string, TimelineImagePresentation>,
): void {
  for (const block of blocks) {
    switch (block.type) {
      case "paragraph": {
        const lone = unwrapLoneImageNode(block.content);
        if (lone) {
          recordImageLayout(layouts, lone.src, "block");
        } else {
          collectInlineImages(block.content, layouts, "inline");
        }
        break;
      }
      case "heading":
        collectInlineImages(block.content, layouts, "inline");
        break;
      case "blockquote":
        collectBlockImages(block.children, layouts);
        break;
      case "list":
        for (const item of block.items) {
          collectBlockImages(item.children, layouts);
        }
        break;
      case "details":
        collectInlineImages(block.summary, layouts, "inline");
        collectBlockImages(block.children, layouts);
        break;
      case "table":
        for (const cell of block.head) {
          collectInlineImages(cell.content, layouts, "inline");
        }
        if (block.rows) {
          for (const row of block.rows) {
            for (const cell of row) {
              collectInlineImages(cell.content, layouts, "inline");
            }
          }
        }
        break;
      case "custom":
        if (Array.isArray(block.content)) {
          collectInlineImages(block.content, layouts, "inline");
        }
        if (Array.isArray(block.children)) {
          collectBlockImages(block.children, layouts);
        }
        break;
      default:
        break;
    }
  }
}

/**
 * Classifies every image in a parsed `TextViewDocument` as `"block"` (lone image
 * paragraph, optionally wrapped in a link) or `"inline"` (mixed with text, sibling
 * images in the same paragraph, headings, table cells, or summary lines).
 *
 * Needed on NSH 0.12.0 because `TextViewImageContext` does not expose an `inline` flag.
 */
export function classifyDocumentImageLayouts(
  doc: TextViewDocument,
): Map<string, TimelineImagePresentation> {
  const layouts = new Map<string, TimelineImagePresentation>();
  collectBlockImages(doc.blocks, layouts);
  if (doc.footnotes) {
    for (const footnote of doc.footnotes) {
      collectBlockImages(footnote.children, layouts);
    }
  }
  return layouts;
}

/** Returns true when an image specifies compact inline-sized numeric dimensions. */
export function isCompactImageDimensions(
  image: Pick<TextViewImage, "width" | "height">,
): boolean {
  if (typeof image.width === "number" && Number.isFinite(image.width) && image.width <= 120) {
    return true;
  }
  if (typeof image.height === "number" && Number.isFinite(image.height) && image.height <= 64) {
    return true;
  }
  return false;
}

/**
 * Resolves whether an image should render as a compact `"inline"` button or a
 * full-width `"block"` card using explicit compact dimensions first, then the
 * markdown body's classified paragraph layout map.
 */
export function resolveTimelineImagePresentation(
  image: Pick<TextViewImage, "src" | "width" | "height">,
  layouts?: ReadonlyMap<string, TimelineImagePresentation> | null,
): TimelineImagePresentation {
  if (isCompactImageDimensions(image)) return "inline";
  const fromDoc = layouts?.get(image.src);
  if (fromDoc) return fromDoc;
  return "block";
}

interface RichNodeLike {
  type?: string;
  text?: string;
  attrs?: Record<string, unknown>;
  content?: RichNodeLike[];
}

/**
 * Extracts plain text from a ProseMirror JSON document returned by `RichEditor.docJson()`.
 */
export function extractPlainTextFromRichDoc(doc: unknown): string {
  if (!doc || typeof doc !== "object") return "";
  const root = doc as RichNodeLike;
  if (!Array.isArray(root.content)) return "";

  const lines: string[] = [];
  for (const block of root.content) {
    lines.push(extractInlineText(block));
  }
  return lines.join("\n").replace(/\s+$/, "");
}

function extractInlineText(node: RichNodeLike): string {
  if (node.type === "text") {
    return typeof node.text === "string" ? node.text : "";
  }
  if (node.type === "hardBreak") {
    return "\n";
  }
  if (node.type === "mention") {
    const attrs = node.attrs && typeof node.attrs === "object" ? node.attrs : null;
    const rawId = typeof attrs?.id === "string" ? attrs.id.trim() : "";
    const rawLabel = typeof attrs?.label === "string" ? attrs.label.trim() : "";
    const raw = (rawId || rawLabel)
      .replace(/\\/g, "/")
      .replace(/^(?:\.\/)+/, "");
    if (!raw) return "";
    return raw.startsWith("@") ? raw : `@${raw}`;
  }
  if (!Array.isArray(node.content)) return "";
  let out = "";
  for (const child of node.content) {
    out += extractInlineText(child);
  }
  return out;
}

/**
 * Computes the adjusted target scroll index after prepending `prependedCount` older items
 * for `wholeTurns` backward pagination so the previously visible anchor item stays fixed.
 */
export function computeAnchorAfterPrepend(
  prevIndex: number,
  prevOffset: number,
  prependedCount: number,
): { index: number; viewOffset: number } {
  const safePrev = Math.max(0, prevIndex);
  const safePrepended = Math.max(0, prependedCount);
  return {
    index: safePrev + safePrepended,
    viewOffset: prevOffset,
  };
}

/**
 * Helper reading a tool call's display model matching Paseo's `buildToolCallDisplayModel`:
 * handles canonical `detail.type` (`shell`/`read`/`edit`/`write`/`search`/`fetch`/`plain_text`/`plan`/`speak`/`sub_agent`)
 * as well as legacy `detail.kind` and `title`.
 */
export function summarizeToolCall(item: Record<string, unknown>): {
  name: string;
  title: string;
  secondaryLabel: string;
  status: string;
  iconKind: string;
  filePath: string | null;
  detailType: string;
  detailText: string;
  command: string | null;
  output: string | null;
  unifiedDiff: string | null;
  content: string | null;
  errorText: string | null;
} {
  const name = typeof item.name === "string" ? item.name : "tool";
  const detail =
    item.detail && typeof item.detail === "object"
      ? (item.detail as Record<string, unknown>)
      : null;
  const detailType =
    typeof detail?.type === "string"
      ? detail.type.toLowerCase()
      : typeof detail?.kind === "string"
        ? detail.kind.toLowerCase()
        : normalizeToolCallKind(item);
  const status = typeof item.status === "string" ? item.status : "running";
  const filePath =
    typeof detail?.filePath === "string"
      ? detail.filePath
      : typeof detail?.path === "string"
        ? detail.path
        : typeof (item.input as Record<string, unknown> | undefined)?.filePath === "string"
          ? String((item.input as Record<string, unknown>).filePath)
          : typeof (item.input as Record<string, unknown> | undefined)?.path === "string"
            ? String((item.input as Record<string, unknown>).path)
            : null;
  const command =
    typeof detail?.command === "string"
      ? detail.command
      : typeof (item.input as Record<string, unknown> | undefined)?.command === "string"
        ? String((item.input as Record<string, unknown>).command)
        : null;
  const output =
    typeof detail?.output === "string"
      ? detail.output
      : typeof detail?.result === "string"
        ? detail.result
        : typeof item.output === "string"
          ? item.output
          : null;
  const unifiedDiff =
    typeof detail?.unifiedDiff === "string"
      ? detail.unifiedDiff
      : typeof detail?.diff === "string"
        ? detail.diff
        : null;
  const content =
    typeof detail?.content === "string"
      ? detail.content
      : typeof detail?.text === "string"
        ? detail.text
        : null;
  const errorText =
    typeof item.error === "string"
      ? item.error
      : typeof detail?.error === "string"
        ? detail.error
        : null;

  const rawTitle = typeof item.title === "string" && item.title.trim() ? item.title.trim() : "";
  const canonicalTitle = (() => {
    if (rawTitle) return rawTitle;
    switch (detailType) {
      case "shell":
        return "Shell";
      case "read":
        return "Read";
      case "edit":
        return "Edit";
      case "write":
        return "Write";
      case "search":
        return "Search";
      case "fetch":
        return "Fetch";
      case "plan":
        return "Plan";
      case "speak":
        return "Spoke";
      case "sub_agent":
      case "subagent":
        return typeof detail?.subagentType === "string" ? detail.subagentType : "Task";
      default:
        return name;
    }
  })();

  const secondaryLabel = (() => {
    if (command) return command.replace(/\s+/g, " ").trim();
    if (filePath) return filePath;
    if (typeof detail?.query === "string") return detail.query;
    if (typeof detail?.url === "string") return detail.url;
    if (typeof detail?.description === "string") return detail.description;
    return "";
  })();

  let detailText = "";
  if (command) {
    detailText = `$ ${command}${output ? `\n\n${output}` : ""}`;
  } else if (unifiedDiff) {
    detailText = unifiedDiff;
  } else if (content) {
    detailText = content;
  } else if (output) {
    detailText = output;
  } else if (item.detail !== undefined && item.detail !== null) {
    try {
      detailText = JSON.stringify(item.detail, null, 2);
    } catch {
      detailText = String(item.detail);
    }
  }

  return {
    name,
    title: canonicalTitle,
    secondaryLabel,
    status,
    iconKind: detailType,
    filePath,
    detailType,
    detailText,
    command,
    output,
    unifiedDiff,
    content,
    errorText,
  };
}

/**
 * Normalizes a `tool_call` payload into a canonical kind string for consecutive
 * collapsible grouping. Prefers `detail.kind` when present.
 */
export function normalizeToolCallKind(item: Record<string, unknown>): string {
  const detail = item.detail;
  if (detail && typeof detail === "object") {
    const kind = (detail as Record<string, unknown>).kind;
    if (typeof kind === "string" && kind.trim().length > 0) {
      return kind.trim().toLowerCase();
    }
  }
  const rawName = typeof item.name === "string" ? item.name.trim().toLowerCase() : "tool";
  if (rawName === "read_file" || rawName === "read" || rawName === "cat") return "read";
  if (rawName === "search" || rawName === "grep" || rawName === "glob" || rawName === "find") {
    return "search";
  }
  if (rawName === "edit_file" || rawName === "write_file" || rawName === "edit" || rawName === "patch") {
    return "edit";
  }
  if (rawName === "shell" || rawName === "bash" || rawName === "exec" || rawName === "run_command") {
    return "shell";
  }
  if (rawName === "fetch" || rawName === "http" || rawName === "web_fetch") return "fetch";
  if (rawName === "subagent" || rawName === "task") return "subagent";
  return rawName || "tool";
}

export interface TurnSummary {
  readonly turnId: string;
  readonly startSeq: number;
  readonly endSeq: number;
  readonly durationMs: number | null;
  /** Original timestamp of the last timeline item in the turn, when available. */
  readonly endedAt: string | null;
  readonly copyText: string;
  readonly completed: boolean;
}

export type BottomAnchorState = "sticky-bottom" | "detached";

/**
 * Derives whether a chat list is still following its content end.
 * The calculation is intentionally independent from NSH so scroll state can be
 * tested deterministically and the UI can expose a return-to-bottom affordance.
 */
export function getBottomAnchorState(input: {
  offsetY: number;
  contentHeight: number;
  viewportHeight: number;
  threshold?: number;
}): BottomAnchorState {
  const maxOffset = Math.max(0, input.contentHeight - input.viewportHeight);
  const distanceFromBottom = Math.max(0, maxOffset - Math.max(0, input.offsetY));
  return distanceFromBottom <= Math.max(0, input.threshold ?? 64)
    ? "sticky-bottom"
    : "detached";
}

export type TimelineDisplayEntry =
  | { readonly kind: "item"; readonly id: string; readonly item: TimelineItemDto }
  | {
      readonly kind: "tool_group";
      readonly id: string;
      readonly toolKind: string;
      readonly summaryLabel?: string;
      readonly items: readonly TimelineItemDto[];
      readonly runningCount: number;
      readonly failedCount: number;
      readonly completedCount: number;
    }
  | {
      readonly kind: "turn_summary";
      readonly id: string;
      readonly turnId: string;
      readonly toolCount: number;
      readonly reasoningCount: number;
      readonly summaryLabel: string;
      readonly items: readonly TimelineItemDto[];
      readonly runningCount: number;
      readonly failedCount: number;
    }
  | {
      readonly kind: "turn_footer";
      readonly id: string;
      readonly summary: TurnSummary;
    };

/**
 * Formats a natural-language deduplicated summary for a mixed-kind activity group
 * (e.g. "Ran 2 commands, read 3 files, edited 1 file").
 */
export function summarizeActivityGroup(items: readonly TimelineItemDto[]): string {
  const counts = new Map<string, number>();
  for (const entry of items) {
    if (entry.itemType === "reasoning") {
      counts.set("reasoning", (counts.get("reasoning") ?? 0) + 1);
      continue;
    }
    const payload = (entry.item && typeof entry.item === "object"
      ? entry.item
      : {}) as Record<string, unknown>;
    const kind = normalizeToolCallKind(payload);
    counts.set(kind, (counts.get(kind) ?? 0) + 1);
  }
  const parts: string[] = [];
  const add = (n: number | undefined, singular: string, plural: string) => {
    if (!n) return;
    parts.push(`${n} ${n === 1 ? singular : plural}`);
  };
  add(counts.get("shell"), "command", "commands");
  add(counts.get("read"), "read", "reads");
  add(counts.get("search"), "search", "searches");
  add(counts.get("edit"), "edit", "edits");
  add(counts.get("write"), "write", "writes");
  add(counts.get("fetch"), "fetch", "fetches");
  add(counts.get("subagent"), "subagent", "subagents");
  const reasoningCount = counts.get("reasoning") ?? 0;
  for (const [k, n] of counts) {
    if (
      ![
        "shell",
        "read",
        "search",
        "edit",
        "write",
        "fetch",
        "subagent",
        "reasoning",
      ].includes(k)
    ) {
      add(n, k, `${k}s`);
    }
  }
  if (parts.length === 0 && reasoningCount > 0) {
    return "Thought";
  }
  return parts.length > 0 ? parts.join(", ") : `${items.length} actions`;
}

export interface GroupTimelineOptions {
  /** When `true`, also fold `reasoning` items into consecutive activity groups. */
  collapseReasoning?: boolean;
  /** When `true`, group mixed-kind consecutive tool calls into a single activity group. */
  mixedKinds?: boolean;
}

/**
 * Collapses consecutive `tool_call` (and optionally `reasoning`) rows into a single
 * `tool_group` entry keyed by stable domain ID `group:<firstItemId>`.
 */
export function groupTimelineItems(
  items: readonly TimelineItemDto[],
  options?: GroupTimelineOptions,
): TimelineDisplayEntry[] {
  const out: TimelineDisplayEntry[] = [];
  const collapseReasoning = Boolean(options?.collapseReasoning);
  const mixedKinds = Boolean(options?.mixedKinds);
  const isGroupable = (entry: TimelineItemDto): boolean =>
    entry.itemType === "tool_call" || (collapseReasoning && entry.itemType === "reasoning");
  let i = 0;

  while (i < items.length) {
    const current = items[i];
    if (!isGroupable(current)) {
      out.push({ kind: "item", id: current.id, item: current });
      i += 1;
      continue;
    }

    const payload = (current.item && typeof current.item === "object"
      ? current.item
      : {}) as Record<string, unknown>;
    const toolKind =
      current.itemType === "reasoning" ? "reasoning" : normalizeToolCallKind(payload);
    const run: TimelineItemDto[] = [current];
    let j = i + 1;

    while (j < items.length && isGroupable(items[j])) {
      if (!mixedKinds) {
        const nextKind =
          items[j].itemType === "reasoning"
            ? "reasoning"
            : normalizeToolCallKind(
                (items[j].item && typeof items[j].item === "object"
                  ? items[j].item
                  : {}) as Record<string, unknown>,
              );
        if (nextKind !== toolKind) break;
      }
      run.push(items[j]);
      j += 1;
    }

    if (run.length === 1) {
      out.push({ kind: "item", id: current.id, item: current });
    } else {
      let runningCount = 0;
      let failedCount = 0;
      let completedCount = 0;
      const kindsSet = new Set<string>();
      for (const entry of run) {
        if (entry.itemType === "reasoning") {
          kindsSet.add("reasoning");
          if (entry.streaming) runningCount += 1;
          else completedCount += 1;
          continue;
        }
        const p = (entry.item && typeof entry.item === "object"
          ? entry.item
          : {}) as Record<string, unknown>;
        kindsSet.add(normalizeToolCallKind(p));
        const status = typeof p.status === "string" ? p.status : "running";
        if (status === "running") runningCount += 1;
        else if (status === "failed") failedCount += 1;
        else completedCount += 1;
      }
      out.push({
        kind: "tool_group",
        id: `group:${run[0].id}`,
        toolKind: kindsSet.size === 1 ? [...kindsSet][0] : "mixed",
        summaryLabel: kindsSet.size > 1 ? summarizeActivityGroup(run) : undefined,
        items: run,
        runningCount,
        failedCount,
        completedCount,
      });
    }

    i = j;
  }

  return out;
}

function isNonTurnTimelineItem(item: TimelineItemDto): boolean {
  if (item.itemType === "provider_switch" || item.itemType === "compaction") {
    return true;
  }
  if (
    !item.turnId &&
    (item.itemType === "error" || item.itemType === "notification" || item.itemType === "plugin")
  ) {
    return true;
  }
  return false;
}

function isConversationalTurnItem(item: TimelineItemDto): boolean {
  return (
    item.itemType === "user_message" ||
    item.itemType === "assistant_message" ||
    item.itemType === "tool_call" ||
    item.itemType === "reasoning"
  );
}

/**
 * Computes per-turn summaries (plain text for Copy, sequence span, duration, completion status).
 */
export function buildTurnSummaries(
  items: readonly TimelineItemDto[],
  isRunning: boolean,
  activeTurnId?: string | null,
): TurnSummary[] {
  const groups = new Map<string, TimelineItemDto[]>();
  const order: string[] = [];

  for (const item of items) {
    if (isNonTurnTimelineItem(item)) continue;
    const turnId = item.turnId ?? `seq_${item.seqStart}`;
    if (!groups.has(turnId)) {
      groups.set(turnId, []);
      order.push(turnId);
    }
    groups.get(turnId)!.push(item);
  }

  const turnOrder = order.filter((tid) => groups.get(tid)!.some(isConversationalTurnItem));

  return turnOrder.map((turnId, idx) => {
    const rows = groups.get(turnId)!;
    let startSeq = rows[0].seqStart;
    let endSeq = rows[0].seqEnd;
    let minMs: number | null = null;
    let maxMs: number | null = null;
    let endedAt: string | null = null;
    const textParts: string[] = [];

    for (const row of rows) {
      if (row.seqStart < startSeq) startSeq = row.seqStart;
      if (row.seqEnd > endSeq) endSeq = row.seqEnd;
      const ts = row.timestamp ? Date.parse(row.timestamp) : Number.NaN;
      if (Number.isFinite(ts)) {
        if (minMs === null || ts < minMs) minMs = ts;
        if (maxMs === null || ts > maxMs) {
          maxMs = ts;
          endedAt = row.timestamp ?? null;
        }
      }
      if (row.itemType === "assistant_message" && row.item && typeof row.item === "object") {
        const text = (row.item as Record<string, unknown>).text;
        if (typeof text === "string" && text.trim().length > 0) {
          textParts.push(text);
        }
      }
    }

    const isActive =
      isRunning && (activeTurnId ? turnId === activeTurnId : idx === turnOrder.length - 1);

    return {
      turnId,
      startSeq,
      endSeq,
      durationMs: minMs !== null && maxMs !== null && maxMs >= minMs ? maxMs - minMs : null,
      endedAt,
      copyText: textParts.join("\n\n"),
      completed: !isActive,
    };
  });
}

/**
 * Builds the virtualized `List` display array combining consecutive same-kind tool groups
 * and optional per-turn footer rows (each keyed by a stable domain ID).
 */
export function buildTimelineDisplayEntries(
  items: readonly TimelineItemDto[],
  isRunning: boolean,
  activeTurnId: string | null | undefined,
  includeTurnFooters: boolean,
  displayOptions?: {
    chatDisplay?: "full" | "collapseToolCalls" | "collapseTurns";
    autoExpandReasoning?: boolean;
  },
): TimelineDisplayEntry[] {
  const mode = displayOptions?.chatDisplay ?? "full";
  const collapseReasoning = displayOptions?.autoExpandReasoning === false;
  const groupOpts: GroupTimelineOptions = {
    collapseReasoning: collapseReasoning && mode !== "full",
    mixedKinds: mode === "collapseToolCalls",
  };

  if (!includeTurnFooters && mode !== "collapseTurns") {
    return groupTimelineItems(items, groupOpts);
  }

  const summaries = new Map(
    buildTurnSummaries(items, isRunning, activeTurnId).map((s) => [s.turnId, s]),
  );
  const out: TimelineDisplayEntry[] = [];
  let currentTurnId: string | null = null;
  let buffer: TimelineItemDto[] = [];

  const flushBuffer = (turnId: string | null): void => {
    if (buffer.length === 0) return;
    const summary = turnId ? summaries.get(turnId) : undefined;
    if (mode === "collapseTurns" && summary?.completed) {
      const workItems = buffer.filter(
        (it) => it.itemType === "tool_call" || it.itemType === "reasoning",
      );
      if (workItems.length > 0) {
        const userMessages = buffer.filter((it) => it.itemType === "user_message");
        const assistantMessages = buffer.filter(
          (it) =>
            it.itemType !== "user_message" &&
            it.itemType !== "tool_call" &&
            it.itemType !== "reasoning",
        );
        for (const u of userMessages) {
          out.push({ kind: "item", id: u.id, item: u });
        }
        let runningCount = 0;
        let failedCount = 0;
        let toolCount = 0;
        let reasoningCount = 0;
        for (const w of workItems) {
          if (w.itemType === "reasoning") {
            reasoningCount += 1;
            if (w.streaming) runningCount += 1;
          } else {
            toolCount += 1;
            const p = (w.item && typeof w.item === "object"
              ? w.item
              : {}) as Record<string, unknown>;
            if (p.status === "running") runningCount += 1;
            else if (p.status === "failed") failedCount += 1;
          }
        }
        out.push({
          kind: "turn_summary",
          id: `turn-summary:${turnId}`,
          turnId: turnId!,
          toolCount,
          reasoningCount,
          summaryLabel: summarizeActivityGroup(workItems),
          items: workItems,
          runningCount,
          failedCount,
        });
        for (const a of assistantMessages) {
          out.push({ kind: "item", id: a.id, item: a });
        }
      } else {
        out.push(...groupTimelineItems(buffer, groupOpts));
      }
    } else {
      out.push(...groupTimelineItems(buffer, groupOpts));
    }

    if (includeTurnFooters && turnId && summary && summary.completed) {
      out.push({
        kind: "turn_footer",
        id: `footer:${turnId}`,
        summary,
      });
    }
    buffer = [];
  };

  for (const item of items) {
    if (isNonTurnTimelineItem(item)) {
      flushBuffer(currentTurnId);
      currentTurnId = null;
      out.push({ kind: "item", id: item.id, item });
      continue;
    }
    const turnId = item.turnId ?? `seq_${item.seqStart}`;
    if (currentTurnId !== null && turnId !== currentTurnId) {
      flushBuffer(currentTurnId);
    }
    currentTurnId = turnId;
    buffer.push(item);
  }
  flushBuffer(currentTurnId);

  return out;
}

function timelineItemEqual(a: TimelineItemDto, b: TimelineItemDto): boolean {
  if (a === b) return true;
  if (
    a.id !== b.id ||
    a.itemType !== b.itemType ||
    a.seqStart !== b.seqStart ||
    a.seqEnd !== b.seqEnd ||
    a.streaming !== b.streaming ||
    a.turnId !== b.turnId ||
    a.timestamp !== b.timestamp
  ) {
    return false;
  }
  if (a.item === b.item) return true;
  try {
    return JSON.stringify(a.item) === JSON.stringify(b.item);
  } catch {
    return false;
  }
}

function displayEntryEqual(a: TimelineDisplayEntry, b: TimelineDisplayEntry): boolean {
  if (a === b) return true;
  if (a.kind !== b.kind || a.id !== b.id) return false;
  if (a.kind === "item" && b.kind === "item") {
    return timelineItemEqual(a.item, b.item);
  }
  if (a.kind === "tool_group" && b.kind === "tool_group") {
    return (
      a.toolKind === b.toolKind &&
      a.runningCount === b.runningCount &&
      a.failedCount === b.failedCount &&
      a.summaryLabel === b.summaryLabel &&
      a.items.length === b.items.length &&
      a.items.every((it, idx) => timelineItemEqual(it, b.items[idx]!))
    );
  }
  if (a.kind === "turn_summary" && b.kind === "turn_summary") {
    return (
      a.turnId === b.turnId &&
      a.summaryLabel === b.summaryLabel &&
      a.runningCount === b.runningCount &&
      a.failedCount === b.failedCount &&
      a.items.length === b.items.length &&
      a.items.every((it, idx) => timelineItemEqual(it, b.items[idx]!))
    );
  }
  if (a.kind === "turn_footer" && b.kind === "turn_footer") {
    return (
      a.summary.turnId === b.summary.turnId &&
      a.summary.completed === b.summary.completed &&
      a.summary.durationMs === b.summary.durationMs &&
      a.summary.copyText === b.summary.copyText &&
      a.summary.endedAt === b.summary.endedAt
    );
  }
  return false;
}

/**
 * Preserves exact object identity (`===`) for unchanged `TimelineDisplayEntry` rows
 * across streaming batches so NSH `List` only updates the actively changing row.
 */
export function stabilizeDisplayEntries(
  prev: readonly TimelineDisplayEntry[],
  next: readonly TimelineDisplayEntry[],
): TimelineDisplayEntry[] {
  if (prev.length === 0) return [...next];
  const prevById = new Map<string, TimelineDisplayEntry>();
  for (const entry of prev) {
    prevById.set(entry.id, entry);
  }
  let anyChanged = prev.length !== next.length;
  const stabilized = next.map((entry, idx) => {
    const existing = prevById.get(entry.id);
    if (existing && displayEntryEqual(existing, entry)) {
      if (prev[idx] !== existing) anyChanged = true;
      return existing;
    }
    anyChanged = true;
    return entry;
  });
  return anyChanged ? stabilized : (prev as TimelineDisplayEntry[]);
}

export interface ScrollAnchorHandle {
  measureScrollPosition(): Promise<{ index: number; offset: number } | null>;
  scrollToIndex(options: { index: number; viewOffset?: number; animated?: boolean }): void;
}

/**
 * Holds the user's reading anchor across an expand/collapse mutation by measuring
 * `measureScrollPosition()` beforehand and restoring via `scrollToIndex` immediately after.
 */
export async function preserveScrollAnchor(
  listRef: ScrollAnchorHandle | null | undefined,
  mutate: () => void,
  waitFrame: () => Promise<void> = () => new Promise((r) => setTimeout(r, 0)),
): Promise<void> {
  let anchor: { index: number; offset: number } | null = null;
  if (listRef) {
    try {
      anchor = await listRef.measureScrollPosition();
    } catch {
      anchor = null;
    }
  }
  mutate();
  await waitFrame();
  if (anchor && listRef) {
    listRef.scrollToIndex({
      index: anchor.index,
      viewOffset: anchor.offset,
      animated: false,
    });
  }
}

export interface PermissionOptionLike {
  optionId: string;
  label: string;
  kind: string;
  description?: string | null;
}

/**
 * Returns `true` when two or more options represent an allow-kind decision.
 * Callers MUST NEVER auto-approve when this returns `true`.
 */
export function isMultiAllowPermission(options: readonly PermissionOptionLike[]): boolean {
  let allowCount = 0;
  for (const opt of options) {
    const kind = opt.kind.toLowerCase();
    if (kind === "allow_once" || kind === "allow_always" || kind.startsWith("allow")) {
      allowCount += 1;
      if (allowCount >= 2) return true;
    }
  }
  return false;
}

/**
 * Detects post-restart / disconnected unsettled rewind outcomes (`unknown`)
 * so the UI displays explicit recovery guidance rather than a generic error.
 */
export function isRewindUnknownError(errorText: string): boolean {
  const lower = errorText.toLowerCase();
  return (
    lower.includes("agent_request_outcome_unknown") ||
    lower.includes("outcome_unknown") ||
    lower.includes('"outcome":"unknown"') ||
    lower.includes('"outcome": "unknown"') ||
    lower.includes("daemon_connection_lost") ||
    lower.includes("outcome is unknown")
  );
}

/**
 * Builds the `agent.fork_context.request` payload:
 * - Completed turns lock `boundarySeq` (and optional `boundaryEpoch` / `boundaryMessageId`).
 * - Running turns OMIT all boundary fields so the daemon performs a live mid-run fork.
 */
export function buildForkPayload(opts: {
  completed: boolean;
  boundarySeq?: number | null;
  boundaryEpoch?: string | null;
  boundaryMessageId?: string | null;
  title?: string;
}): Record<string, unknown> {
  const payload: Record<string, unknown> = {};
  if (opts.title !== undefined && opts.title.trim().length > 0) {
    payload.title = opts.title.trim();
  }
  if (opts.completed) {
    if (opts.boundarySeq !== undefined && opts.boundarySeq !== null) {
      payload.boundarySeq = opts.boundarySeq;
    }
    if (opts.boundaryEpoch) {
      payload.boundaryEpoch = opts.boundaryEpoch;
    }
    if (opts.boundaryMessageId) {
      payload.boundaryMessageId = opts.boundaryMessageId;
    }
  }
  return payload;
}

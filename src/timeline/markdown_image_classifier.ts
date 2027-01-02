/**
 * Safe inline image URL allowlist & Markdown image layout classification
 * (`"inline"` vs `"block"`) for `AgentTimeline`'s `TextView`.
 */

import type {
  TextViewBlock,
  TextViewDocument,
  TextViewImage,
  TextViewInline,
} from "../ui";

const SAFE_DATA_IMAGE_RE = /^data:image\/(png|jpeg|jpg|gif|webp|bmp);base64,[A-Za-z0-9+/=\s]+$/i;
const LOCAL_PROXY_HOST_RE = /^https?:\/\/(127\.0\.0\.1|localhost|\[::1\])(:\d+)?(\/|$)/i;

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

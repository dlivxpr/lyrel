/**
 * Pure file routing, syntax language inference, image data URI formatting,
 * **Git merge conflict** marker parsing, and error classification helpers for
 * the multi-tab `Editor` panel.
 */
import type { ReviewAttachmentMirrorEntry } from "../store/code_review_store";

/** Preview surface route selected by MIME type and file extension. */
export type PreviewRouteKind = "markdown" | "image" | "text" | "binary";

/** One parsed **Git merge conflict** block (`<<<<<<<` … `=======` … `>>>>>>>`). */
export interface MergeConflictBlock {
  /** Zero-based index within the file. */
  readonly index: number;
  /** Zero-based line index of the `<<<<<<<` marker. */
  readonly startLine: number;
  /** Zero-based line index of the `=======` marker. */
  readonly separatorLine: number;
  /** Zero-based line index of the `>>>>>>>` marker. */
  readonly endLine: number;
  /** Label after `<<<<<<<` (e.g. `HEAD`). */
  readonly oursLabel: string;
  /** Label after `>>>>>>>` (e.g. `feature/branch`). */
  readonly theirsLabel: string;
  /** Content lines on the "ours" side. */
  readonly ours: string;
  /** Content lines on the "theirs" side. */
  readonly theirs: string;
}

const MARKDOWN_EXTS = new Set(["md", "markdown", "mdx"]);

const IMAGE_EXTS = new Set(["png", "jpg", "jpeg", "gif", "webp", "svg"]);

const BINARY_EXTS = new Set([
  "pdf",
  "zip",
  "tar",
  "gz",
  "bz2",
  "xz",
  "7z",
  "rar",
  "exe",
  "dll",
  "so",
  "dylib",
  "wasm",
  "bin",
  "ico",
  "woff",
  "woff2",
  "ttf",
  "otf",
  "mp3",
  "mp4",
  "mov",
  "avi",
  "wav",
  "ogg",
  "sqlite",
  "db",
  "doc",
  "docx",
  "xls",
  "xlsx",
  "ppt",
  "pptx",
]);

const EXT_LANGUAGE_MAP: Readonly<Record<string, string>> = {
  ts: "typescript",
  mts: "typescript",
  cts: "typescript",
  tsx: "tsx",
  js: "javascript",
  mjs: "javascript",
  cjs: "javascript",
  jsx: "jsx",
  rs: "rust",
  py: "python",
  go: "go",
  java: "java",
  kt: "kotlin",
  swift: "swift",
  c: "c",
  h: "c",
  cc: "cpp",
  cpp: "cpp",
  hpp: "cpp",
  cs: "csharp",
  rb: "ruby",
  php: "php",
  sh: "bash",
  bash: "bash",
  zsh: "bash",
  ps1: "powershell",
  json: "json",
  jsonc: "json",
  yml: "yaml",
  yaml: "yaml",
  toml: "toml",
  xml: "xml",
  html: "html",
  htm: "html",
  css: "css",
  scss: "scss",
  less: "less",
  sql: "sql",
  md: "markdown",
  markdown: "markdown",
  mdx: "markdown",
  graphql: "graphql",
  gql: "graphql",
  vue: "html",
  svelte: "html",
  zig: "zig",
  lua: "lua",
  ini: "ini",
  env: "ini",
  diff: "diff",
  patch: "diff",
  txt: "text",
  log: "text",
};

const FILENAME_LANGUAGE_MAP: Readonly<Record<string, string>> = {
  dockerfile: "dockerfile",
  makefile: "makefile",
  gnumakefile: "makefile",
  cmakelists: "cmake",
  "cargo.lock": "toml",
  ".gitignore": "gitignore",
  ".gitattributes": "ini",
  ".editorconfig": "ini",
};

const EXT_MIME_FALLBACK: Readonly<Record<string, string>> = {
  png: "image/png",
  jpg: "image/jpeg",
  jpeg: "image/jpeg",
  gif: "image/gif",
  webp: "image/webp",
  svg: "image/svg+xml",
  pdf: "application/pdf",
};

/** Extracts the normalized lowercase basename from a relative or absolute path. */
export function fileBasename(filePath: string): string {
  const normalized = filePath.replace(/\\/g, "/");
  const idx = normalized.lastIndexOf("/");
  return idx >= 0 ? normalized.slice(idx + 1) : normalized;
}

/** Extracts the lowercase extension without the leading dot, or `""` if none. */
export function fileExtension(filePath: string): string {
  const base = fileBasename(filePath);
  const dot = base.lastIndexOf(".");
  if (dot <= 0 || dot === base.length - 1) return "";
  return base.slice(dot + 1).toLowerCase();
}

/**
 * Routes a file path & MIME type to the appropriate preview surface:
 * - Markdown (`.md`, `.markdown`, `.mdx`) -> `"markdown"` (`TextView` ↔ `Editor`)
 * - Images (`.png`, `.jpg`, `.jpeg`, `.gif`, `.webp`, `.svg`, `image/*`) -> `"image"`
 * - PDF & other binary files -> `"binary"`
 * - Everything else -> `"text"` (`Editor`)
 */
export function detectPreviewRoute(
  filePath: string,
  mimeType: string,
  isBinary = false,
): PreviewRouteKind {
  const ext = fileExtension(filePath);
  const mime = mimeType.trim().toLowerCase();

  if (IMAGE_EXTS.has(ext) || mime.startsWith("image/")) {
    return "image";
  }
  if (ext === "pdf" || mime === "application/pdf" || BINARY_EXTS.has(ext)) {
    return "binary";
  }
  if (MARKDOWN_EXTS.has(ext) || mime === "text/markdown" || mime === "text/x-markdown") {
    return "markdown";
  }
  if (isBinary) {
    return "binary";
  }
  return "text";
}

/** Maps a file path to an NSH `Editor` syntax highlighting language identifier. */
export function detectEditorLanguage(filePath: string): string | null {
  const base = fileBasename(filePath).toLowerCase();
  if (base in FILENAME_LANGUAGE_MAP) {
    return FILENAME_LANGUAGE_MAP[base];
  }
  const ext = fileExtension(filePath);
  if (ext && ext in EXT_LANGUAGE_MAP) {
    return EXT_LANGUAGE_MAP[ext];
  }
  return null;
}

/** Builds a `data:<mime>;base64,<content>` URI for image previews. */
export function buildImageDataUri(
  mimeType: string,
  base64Content: string | null | undefined,
  filePath?: string,
): string | null {
  const clean = base64Content?.trim();
  if (!clean) return null;
  let mime = mimeType.trim().toLowerCase();
  if (!mime.startsWith("image/") && filePath) {
    const ext = fileExtension(filePath);
    mime = EXT_MIME_FALLBACK[ext] ?? "image/png";
  }
  if (!mime.startsWith("image/")) {
    mime = "image/png";
  }
  return `data:${mime};base64,${clean}`;
}

/** Parses `<<<<<<<` / `=======` / `>>>>>>>` **Git merge conflict** blocks with 0-based lines. */
export function findMergeConflicts(text: string): MergeConflictBlock[] {
  const lines = text.split(/\r?\n/);
  const blocks: MergeConflictBlock[] = [];
  let inBlock = false;
  let startLine = -1;
  let baseLine = -1;
  let separatorLine = -1;
  let oursLabel = "";

  for (let i = 0; i < lines.length; i += 1) {
    const line = lines[i];
    if (!inBlock && line.startsWith("<<<<<<<")) {
      inBlock = true;
      startLine = i;
      baseLine = -1;
      separatorLine = -1;
      oursLabel = line.slice(7).trim();
    } else if (inBlock && separatorLine < 0 && line.startsWith("|||||||")) {
      baseLine = i;
    } else if (inBlock && separatorLine < 0 && line.startsWith("=======")) {
      separatorLine = i;
    } else if (inBlock && separatorLine >= 0 && line.startsWith(">>>>>>>")) {
      const oursEnd = baseLine >= 0 ? baseLine : separatorLine;
      blocks.push({
        index: blocks.length,
        startLine,
        separatorLine,
        endLine: i,
        oursLabel,
        theirsLabel: line.slice(7).trim(),
        ours: lines.slice(startLine + 1, oursEnd).join("\n"),
        theirs: lines.slice(separatorLine + 1, i).join("\n"),
      });
      inBlock = false;
      startLine = -1;
      baseLine = -1;
      separatorLine = -1;
      oursLabel = "";
    }
  }
  return blocks;
}

/**
 * Builds a structured **Attachment** representing one file's **Git merge conflict**
 * context for handoff to the **Composer** draft.
 */
export function buildMergeConflictAttachment(
  filePath: string,
  blocks: readonly MergeConflictBlock[],
): ReviewAttachmentMirrorEntry {
  const norm = filePath.replace(/\\/g, "/").replace(/^\/+/, "");
  const count = blocks.length;
  const suffix = count > 0 ? ` (${count})` : "";
  return {
    id: `merge-conflict:${norm}:${count}`,
    kind: "git_merge_conflict",
    label: `Merge conflict: ${norm}${suffix}`,
    payload: {
      filePath: norm,
      conflictCount: count,
      blocks: blocks.map((b) => ({
        index: b.index,
        startLine: b.startLine + 1,
        endLine: b.endLine + 1,
        oursLabel: b.oursLabel,
        theirsLabel: b.theirsLabel,
        ours: b.ours,
        theirs: b.theirs,
      })),
    },
  };
}

/** Formats byte lengths cleanly for binary file metadata cards. */
export function formatByteSize(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) return "0 B";
  if (bytes < 1024) return `${Math.round(bytes)} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(1)} GB`;
}

/** Joins a workspace `cwd` and repo-relative path using the host separator style of `cwd`. */
export function joinAbsPath(cwd: string, relPath: string): string {
  const usesBackslash = cwd.includes("\\") && !cwd.includes("/");
  const sep = usesBackslash ? "\\" : "/";
  const base = cwd.replace(/[\\/]+$/, "");
  const rel = relPath.replace(/^[\\/]+/, "").replace(/[\\/]+/g, sep);
  if (!rel) return base;
  return `${base}${sep}${rel}`;
}

/** Checks for the stable `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` error code. */
export function isPlatformUnavailableError(err: unknown): boolean {
  return String(err ?? "").includes("ERR_FEATURE_UNAVAILABLE_ON_PLATFORM");
}

/** Checks for the daemon's `stale_write_conflict` optimistic concurrency error code. */
export function isStaleWriteConflictError(err: unknown): boolean {
  return String(err ?? "").includes("stale_write_conflict");
}

/** Line ending convention preserved across loads and saves. */
export type LineSeparator = "\r\n" | "\n";

/** Detects whether text uses CRLF (`\r\n`) or LF (`\n`) line endings. */
export function detectLineSeparator(content: string): LineSeparator {
  return content.includes("\r\n") ? "\r\n" : "\n";
}

/** Normalizes line endings in `content` to match `lineSeparator`. */
export function applyLineSeparator(content: string, lineSeparator: LineSeparator): string {
  const lf = content.replace(/\r\n|\r/g, "\n");
  return lineSeparator === "\r\n" ? lf.replace(/\n/g, "\r\n") : lf;
}

/** Checks whether an extension indicates an image that requires base64 binary reads. */
export function isImageFilePath(filePath: string): boolean {
  return IMAGE_EXTS.has(fileExtension(filePath));
}

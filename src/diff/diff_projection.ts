/**
 * Pure projection utilities converting reassembled binary `diff` frame snapshots
 * (`DiffSnapshotDto` / `DiffFileBodyDto` from `lyrel-native`) into unified patches,
 * UTF-16 `DiffDecoration` highlight ranges, fallback classifications, and stats.
 */
import type {
  DiffEntryDto,
  DiffFileBodyDto,
  DiffHighlightRunDto,
  DiffSnapshotDto,
} from "lyrel-native";
import type { DiffDecoration, EditorToken } from "../ui";

/** Rendering classification for one `DiffEntryDto` inside a `DiffSnapshotDto`. */
export type DiffEntryDisplayState = "renderable" | "binary" | "omitted" | "too_large";

/** Aggregate statistics across all entries in a `DiffSnapshotDto`. */
export interface DiffSnapshotTotals {
  readonly added: number;
  readonly deleted: number;
  readonly files: number;
  readonly renderableCount: number;
  readonly binaryCount: number;
  readonly omittedCount: number;
  readonly tooLargeCount: number;
}

/** Options for converting a `DiffSnapshotDto` into a unified patch string. */
export interface DiffProjectionOptions {
  /** Restricts patch output to the given repo-relative paths. */
  readonly paths?: readonly string[];
  /** Additional manually loaded file bodies (from on-demand fallback expansion). */
  readonly extraBodies?: Readonly<Record<string, DiffFileBodyDto>>;
}

/** Client-owned Diff toolbar state; native DiffView receives these values directly. */
export interface DiffToolbarState {
  readonly ignoreWhitespace: boolean;
  readonly softWrap: boolean;
  readonly expandAll: boolean;
}

/** Toggles one Diff toolbar option without mutating the caller's state. */
export function toggleDiffToolbar(
  state: DiffToolbarState,
  key: keyof DiffToolbarState,
): DiffToolbarState {
  return { ...state, [key]: !state[key] };
}

const EXTENSION_LANGUAGE_MAP: Readonly<Record<string, string>> = {
  ts: "typescript",
  tsx: "tsx",
  mts: "typescript",
  cts: "typescript",
  js: "javascript",
  jsx: "jsx",
  mjs: "javascript",
  cjs: "javascript",
  rs: "rust",
  py: "python",
  go: "go",
  json: "json",
  yml: "yaml",
  yaml: "yaml",
  toml: "toml",
  md: "markdown",
  markdown: "markdown",
  css: "css",
  scss: "scss",
  html: "html",
  xml: "xml",
  svg: "xml",
  sh: "bash",
  bash: "bash",
  zsh: "bash",
  sql: "sql",
  c: "c",
  h: "c",
  cpp: "cpp",
  hpp: "cpp",
  cc: "cpp",
  java: "java",
  kt: "kotlin",
  swift: "swift",
  rb: "ruby",
  dockerfile: "dockerfile",
};

/** Maps a daemon `DiffHighlightStyle` token name onto `DiffView`'s `EditorToken`. */
export function mapHighlightStyleToEditorToken(style: string): EditorToken | null {
  switch (style) {
    case "comment":
      return "comment";
    case "keyword":
      return "keyword";
    case "string":
    case "regexp":
    case "escape":
    case "diffAddition":
      return "string";
    case "number":
    case "literal":
      return "number";
    case "function":
    case "definition":
    case "class":
    case "type":
    case "heading":
    case "link":
      return "title";
    case "tag":
    case "attribute":
    case "property":
    case "meta":
      return "attr";
    case "variable":
    case "operator":
    case "punctuation":
      return "built";
    case "diffDeletion":
      return "deletion";
    default:
      return null;
  }
}

/** Normalizes a repo-relative path to forward slashes with no Windows verbatim or leading slash. */
export function normalizeDiffPath(path: string): string {
  let s = path.trim().replace(/\\/g, "/");
  if (s.startsWith("//?/UNC/") || s.startsWith("//?/unc/")) {
    s = `//${s.slice(8)}`;
  } else if (s.startsWith("//?/") || s.startsWith("//./")) {
    s = s.slice(4);
  }
  while (s.startsWith("./")) {
    s = s.slice(2);
  }
  return s.replace(/^\/+/, "");
}

/** Best-effort language identifier derived from a repo-relative file path. */
export function detectLanguageFromPath(path: string): string | null {
  const norm = normalizeDiffPath(path);
  const base = norm.split("/").pop() ?? norm;
  const dot = base.lastIndexOf(".");
  if (dot <= 0 || dot === base.length - 1) {
    return null;
  }
  const ext = base.slice(dot + 1).toLowerCase();
  return EXTENSION_LANGUAGE_MAP[ext] ?? null;
}

/** Formats one `DiffFileBodyDto` + `DiffEntryDto` pair as a git-style unified patch. */
export function diffFileBodyToUnifiedPatch(
  entry: DiffEntryDto,
  body: DiffFileBodyDto,
): string {
  const newPath = normalizeDiffPath(entry.path);
  const oldPath = normalizeDiffPath(entry.oldPath ?? entry.path);
  const lines: string[] = [];

  lines.push(`diff --git a/${oldPath} b/${newPath}`);
  if (entry.change === "added") {
    lines.push("new file mode 100644");
    lines.push("--- /dev/null");
    lines.push(`+++ b/${newPath}`);
  } else if (entry.change === "deleted") {
    lines.push("deleted file mode 100644");
    lines.push(`--- a/${oldPath}`);
    lines.push("+++ /dev/null");
  } else if (entry.change === "renamed" && entry.oldPath) {
    lines.push(`rename from ${oldPath}`);
    lines.push(`rename to ${newPath}`);
    lines.push(`--- a/${oldPath}`);
    lines.push(`+++ b/${newPath}`);
  } else {
    lines.push(`--- a/${oldPath}`);
    lines.push(`+++ b/${newPath}`);
  }

  for (const hunk of body.hunks) {
    lines.push(
      `@@ -${hunk.oldStart},${hunk.oldCount} +${hunk.newStart},${hunk.newCount} @@`,
    );
    for (const line of hunk.lines) {
      if (line.kind === "header") continue;
      if (line.kind === "add") {
        lines.push(`+${line.content}`);
      } else if (line.kind === "remove") {
        lines.push(`-${line.content}`);
      } else {
        lines.push(` ${line.content}`);
      }
    }
  }

  return lines.join("\n");
}

/** Projects all renderable text entries of a `DiffSnapshotDto` into one unified patch. */
export function diffSnapshotToUnifiedPatch(
  snapshot: DiffSnapshotDto,
  options?: DiffProjectionOptions,
): string {
  const bodyByPath = new Map<string, DiffFileBodyDto>();
  for (const f of snapshot.files) {
    bodyByPath.set(normalizeDiffPath(f.path), f);
  }
  if (options?.extraBodies) {
    for (const [p, f] of Object.entries(options.extraBodies)) {
      bodyByPath.set(normalizeDiffPath(p), f);
    }
  }

  const allowed = options?.paths
    ? new Set(options.paths.map(normalizeDiffPath))
    : null;
  const omittedSet = new Set(snapshot.omitted.map(normalizeDiffPath));
  const patches: string[] = [];

  for (const entry of snapshot.entries) {
    const norm = normalizeDiffPath(entry.path);
    if (allowed && !allowed.has(norm)) continue;
    if (entry.content === "binary") continue;
    const extraLoaded = Boolean(
      options?.extraBodies && options.extraBodies[entry.path],
    ) || Boolean(options?.extraBodies && options.extraBodies[norm]);
    if (!extraLoaded && omittedSet.has(norm)) continue;

    const body = bodyByPath.get(norm);
    if (!body || body.hunks.length === 0) continue;
    patches.push(diffFileBodyToUnifiedPatch(entry, body));
  }

  return patches.join("\n");
}

function appendLineDecorations(
  out: DiffDecoration[],
  path: string,
  side: "old" | "new",
  line: number,
  runs: readonly DiffHighlightRunDto[],
): void {
  let col = 0;
  for (const run of runs) {
    if (run.length <= 0) continue;
    const token = mapHighlightStyleToEditorToken(run.style);
    if (token !== null) {
      out.push({
        side,
        path,
        range: {
          start: { line, column: col },
          end: { line, column: col + run.length },
        },
        token,
      });
    }
    col += run.length;
  }
}

/**
 * Projects daemon UTF-16 `DiffHighlightRunDto` spans onto `DiffView` `DiffDecoration`
 * ranges (0-based file lines and UTF-16 code unit columns).
 */
export function diffFileBodyToDecorations(
  path: string,
  body: DiffFileBodyDto,
): DiffDecoration[] {
  const normPath = normalizeDiffPath(path);
  const decorations: DiffDecoration[] = [];

  for (const hunk of body.hunks) {
    let oldLine = Math.max(0, hunk.oldStart - 1);
    let newLine = Math.max(0, hunk.newStart - 1);

    for (const line of hunk.lines) {
      if (line.kind === "header") continue;
      if (line.kind === "context") {
        if (line.runs.length > 0) {
          appendLineDecorations(decorations, normPath, "old", oldLine, line.runs);
          appendLineDecorations(decorations, normPath, "new", newLine, line.runs);
        }
        oldLine += 1;
        newLine += 1;
      } else if (line.kind === "remove") {
        if (line.runs.length > 0) {
          appendLineDecorations(decorations, normPath, "old", oldLine, line.runs);
        }
        oldLine += 1;
      } else if (line.kind === "add") {
        if (line.runs.length > 0) {
          appendLineDecorations(decorations, normPath, "new", newLine, line.runs);
        }
        newLine += 1;
      }
    }
  }

  return decorations;
}

/** Projects decorations across all renderable files in a `DiffSnapshotDto`. */
export function diffSnapshotToDecorations(
  snapshot: DiffSnapshotDto,
  options?: DiffProjectionOptions,
): DiffDecoration[] {
  const bodyByPath = new Map<string, DiffFileBodyDto>();
  for (const f of snapshot.files) {
    bodyByPath.set(normalizeDiffPath(f.path), f);
  }
  if (options?.extraBodies) {
    for (const [p, f] of Object.entries(options.extraBodies)) {
      bodyByPath.set(normalizeDiffPath(p), f);
    }
  }
  const allowed = options?.paths
    ? new Set(options.paths.map(normalizeDiffPath))
    : null;
  const out: DiffDecoration[] = [];

  for (const entry of snapshot.entries) {
    const norm = normalizeDiffPath(entry.path);
    if (allowed && !allowed.has(norm)) continue;
    if (entry.content === "binary") continue;
    const body = bodyByPath.get(norm);
    if (!body) continue;
    out.push(...diffFileBodyToDecorations(norm, body));
  }
  return out;
}

/**
 * Classifies how a `DiffEntryDto` should be presented: full diff (`"renderable"`)
 * or a lightweight metadata fallback card (`"binary"`, `"omitted"`, `"too_large"`).
 */
export function classifyDiffEntry(
  snapshot: DiffSnapshotDto,
  entry: DiffEntryDto,
  loadedPaths?: ReadonlySet<string>,
): DiffEntryDisplayState {
  const norm = normalizeDiffPath(entry.path);
  if (loadedPaths) {
    for (const p of loadedPaths) {
      if (normalizeDiffPath(p) === norm) {
        return "renderable";
      }
    }
  }
  if (entry.content === "binary") {
    return "binary";
  }
  if (snapshot.omitted.some((p) => normalizeDiffPath(p) === norm)) {
    return "omitted";
  }
  const hasBody =
    entry.body ||
    snapshot.files.some(
      (f) => normalizeDiffPath(f.path) === norm && f.hunks.length > 0,
    );
  if (snapshot.diffTooLarge && !hasBody) {
    return "too_large";
  }
  return hasBody ? "renderable" : "omitted";
}

/** Computes aggregate diff metrics and fallback counts across a `DiffSnapshotDto`. */
export function computeSnapshotTotals(
  snapshot: DiffSnapshotDto,
  loadedPaths?: ReadonlySet<string>,
): DiffSnapshotTotals {
  let added = 0;
  let deleted = 0;
  let renderableCount = 0;
  let binaryCount = 0;
  let omittedCount = 0;
  let tooLargeCount = 0;

  for (const entry of snapshot.entries) {
    added += entry.additions;
    deleted += entry.deletions;
    const state = classifyDiffEntry(snapshot, entry, loadedPaths);
    if (state === "renderable") renderableCount += 1;
    else if (state === "binary") binaryCount += 1;
    else if (state === "omitted") omittedCount += 1;
    else tooLargeCount += 1;
  }

  return {
    added,
    deleted,
    files: snapshot.entries.length,
    renderableCount,
    binaryCount,
    omittedCount,
    tooLargeCount,
  };
}

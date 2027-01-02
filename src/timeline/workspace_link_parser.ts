/**
 * Workspace-relative & `path:line(:col)` link interception for timeline `TextView`.
 */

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
export function formatWorkspaceLinkTarget(
  link: Extract<ParsedTimelineLink, { kind: "workspace_file" }>,
): string {
  if (link.line !== undefined && link.column !== undefined) {
    return `${link.path}:${link.line}:${link.column}`;
  }
  if (link.line !== undefined) {
    return `${link.path}:${link.line}`;
  }
  return link.path;
}

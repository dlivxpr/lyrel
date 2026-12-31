/**
 * Pure helpers for the cross-platform Terminal pane:
 * - Clickable HTTP(S) URL and workspace-relative path (`path:line(:col)`) detection
 * - Rendered terminal text search (line/col match indexing & wrap navigation)
 * - Shell-safe file drop/paste path escaping (POSIX, PowerShell, cmd)
 * - Mobile accessory synthetic key encoding (`Esc`, `Tab`, `Ctrl`, arrows)
 */

export type TerminalShellKind = "bash" | "zsh" | "fish" | "powershell" | "cmd" | "posix";

export type TerminalLink =
  | {
      readonly kind: "url";
      readonly raw: string;
      readonly url: string;
    }
  | {
      readonly kind: "path";
      readonly raw: string;
      readonly path: string;
      readonly line?: number;
      readonly column?: number;
    };

export interface TerminalFindMatch {
  readonly line: number;
  readonly startCol: number;
  readonly endCol: number;
  readonly lineText: string;
}

export type AccessoryKeyName = "esc" | "tab" | "enter" | "up" | "down" | "left" | "right";

export type AccessoryBarLayout = "wide" | "standard" | "narrow";

/** Resolves the three deterministic accessory layouts from the available width. */
export function resolveAccessoryBarLayout(width: number): AccessoryBarLayout {
  if (!Number.isFinite(width) || width < 300) return "narrow";
  return width >= 660 ? "wide" : "standard";
}

const URL_RE = /https?:\/\/[^\s<>"'`\])]+/gi;
const REL_PATH_RE =
  /(?:^|[\s([{"'`])((?:\.\/)?[A-Za-z0-9_.-]+(?:\/[A-Za-z0-9_.-]+)+(?::(\d+))?(?::(\d+))?)/g;

const MAX_DETECTED_LINKS = 24;

function stripTrailingPunctuation(raw: string): string {
  let out = raw;
  while (out.length > 0 && /[.,;:!?)]$/.test(out)) {
    out = out.slice(0, -1);
  }
  return out;
}

function isSafeRelativePath(path: string): boolean {
  if (!path || path.startsWith("/") || path.startsWith("\\")) return false;
  if (path.includes("://")) return false;
  const segments = path.split("/");
  for (const seg of segments) {
    if (seg === "..") return false;
  }
  return true;
}

/**
 * Extracts unique clickable `http(s)` URLs and local relative file paths
 * (`path/to/file.ts:line(:col)`) from rendered terminal text.
 */
export function detectTerminalLinks(text: string): TerminalLink[] {
  if (!text) return [];
  const seen = new Set<string>();
  const links: TerminalLink[] = [];

  URL_RE.lastIndex = 0;
  let match: RegExpExecArray | null;
  while ((match = URL_RE.exec(text)) !== null && links.length < MAX_DETECTED_LINKS) {
    const cleaned = stripTrailingPunctuation(match[0]);
    if (!cleaned || seen.has(`url:${cleaned}`)) continue;
    seen.add(`url:${cleaned}`);
    links.push({ kind: "url", raw: cleaned, url: cleaned });
  }

  REL_PATH_RE.lastIndex = 0;
  while ((match = REL_PATH_RE.exec(text)) !== null && links.length < MAX_DETECTED_LINKS) {
    const raw = match[1];
    if (!raw) continue;
    const lineNum = match[2] ? Number.parseInt(match[2], 10) : undefined;
    const colNum = match[3] ? Number.parseInt(match[3], 10) : undefined;
    let pathOnly = raw;
    if (match[2]) {
      const suffix = match[3] ? `:${match[2]}:${match[3]}` : `:${match[2]}`;
      pathOnly = raw.slice(0, raw.length - suffix.length);
    }
    if (!isSafeRelativePath(pathOnly)) continue;
    // Skip URL fragments already matched as http(s)://...
    if (match.index > 0) {
      const before = text.slice(Math.max(0, match.index - 8), match.index + 1);
      if (before.includes("://")) continue;
    }
    const key = `path:${raw}`;
    if (seen.has(key)) continue;
    seen.add(key);
    links.push({
      kind: "path",
      raw,
      path: pathOnly,
      line: lineNum && Number.isFinite(lineNum) ? lineNum : undefined,
      column: colNum && Number.isFinite(colNum) ? colNum : undefined,
    });
  }

  return links;
}

/**
 * Case-insensitive substring search over lines returned by `terminalRef.text()`.
 */
export function findTerminalMatches(text: string, query: string): TerminalFindMatch[] {
  const needle = query.trim().toLowerCase();
  if (!text || !needle) return [];

  const lines = text.split(/\r?\n/);
  const matches: TerminalFindMatch[] = [];
  for (let lineIdx = 0; lineIdx < lines.length; lineIdx++) {
    const lineText = lines[lineIdx];
    const lower = lineText.toLowerCase();
    let from = 0;
    while (from <= lower.length - needle.length) {
      const hit = lower.indexOf(needle, from);
      if (hit < 0) break;
      matches.push({
        line: lineIdx,
        startCol: hit,
        endCol: hit + needle.length,
        lineText,
      });
      from = hit + Math.max(1, needle.length);
    }
  }
  return matches;
}

/** Wraps active find index cleanly around `[0, total)`. */
export function stepFindIndex(
  current: number | null,
  total: number,
  delta: 1 | -1,
): number | null {
  if (total <= 0) return null;
  if (current === null) return delta === 1 ? 0 : total - 1;
  return (current + delta + total) % total;
}

/** Normalizes a shell family string from a **Terminal profile** into an escaping mode. */
export function resolveShellKind(shell?: string | null, isWindows?: boolean): TerminalShellKind {
  const normalized = (shell ?? "").trim().toLowerCase();
  if (normalized === "powershell" || normalized === "pwsh") return "powershell";
  if (normalized === "cmd" || normalized === "cmd.exe") return "cmd";
  if (normalized === "bash" || normalized === "zsh" || normalized === "fish") return normalized;
  return isWindows ? "powershell" : "posix";
}

/**
 * Escapes a single dropped/pasted filesystem path safely for the target shell.
 * - POSIX (`bash`/`zsh`/`fish`/`posix`): single-quoted with `'\''` escape
 * - PowerShell: single-quoted with `''` escape
 * - Windows `cmd`: double-quoted with `""` escape
 */
export function escapePathForShell(path: string, shellKind: TerminalShellKind): string {
  if (shellKind === "powershell") {
    const escaped = path.replace(/'/g, "''");
    return `'${escaped}'`;
  }
  if (shellKind === "cmd") {
    const escaped = path.replace(/"/g, '""');
    return `"${escaped}"`;
  }
  // POSIX single-quote escaping: never interprets $, `, \, !, or whitespace.
  const escaped = path.replace(/'/g, "'\"'\"'");
  return `'${escaped}'`;
}

/** Formats multiple dropped/pasted file paths as a single shell-safe input string. */
export function formatDroppedPaths(
  paths: readonly string[],
  shellKind: TerminalShellKind = "posix",
): string {
  return paths
    .filter((p) => p.length > 0)
    .map((p) => escapePathForShell(p, shellKind))
    .join(" ");
}

/**
 * Encodes a mobile accessory bar synthetic key (or `Ctrl + <letter>`) into raw PTY bytes.
 */
export function encodeAccessoryKey(key: AccessoryKeyName): string {
  switch (key) {
    case "esc":
      return "\x1b";
    case "tab":
      return "\t";
    case "enter":
      return "\r";
    case "up":
      return "\x1b[A";
    case "down":
      return "\x1b[B";
    case "right":
      return "\x1b[C";
    case "left":
      return "\x1b[D";
  }
}

/**
 * Applies a sticky `Ctrl` modifier to user input text (e.g. `"c"` -> `"\x03"`).
 * Only ASCII letters `a`–`z` / `A`–`Z` and common control symbols (`[`, `\`, `]`, `^`, `_`, `@`)
 * are transformed; all other strings pass through unchanged.
 */
export function applyStickyCtrl(data: string): string {
  if (data.length !== 1) return data;
  const code = data.toUpperCase().charCodeAt(0);
  if (code >= 0x40 && code <= 0x5f) {
    return String.fromCharCode(code - 0x40);
  }
  return data;
}

/** Applies sticky terminal modifiers in a stable order: Ctrl, Shift, then Alt. */
export function applyStickyModifiers(
  data: string,
  modifiers: { ctrl: boolean; shift: boolean; alt: boolean },
): string {
  let result = modifiers.ctrl ? applyStickyCtrl(data) : data;
  if (modifiers.shift && result.length === 1 && /[a-z]/.test(result)) {
    result = result.toUpperCase();
  }
  return modifiers.alt && result.length > 0 ? `\x1b${result}` : result;
}

export interface TerminalAiCliPreset {
  readonly id: "claude" | "codex" | "opencode" | "pi";
  readonly label: string;
  readonly command: string;
}

/** Built-in Paseo AI CLI presets offered in the terminal quick-launch menu. */
export const AI_CLI_TERMINAL_PRESETS: readonly TerminalAiCliPreset[] = [
  { id: "claude", label: "Claude Code", command: "claude" },
  { id: "codex", label: "Codex", command: "codex" },
  { id: "opencode", label: "OpenCode", command: "opencode" },
  { id: "pi", label: "Pi", command: "pi" },
];

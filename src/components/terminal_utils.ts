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
  if (normalized === "git-bash" || normalized === "gitbash") return "bash";
  if (normalized === "bash" || normalized === "zsh" || normalized === "fish") return normalized;
  return isWindows ? "powershell" : "posix";
}

const WINDOWS_FILE_URI_DRIVE_RE = /^\/([A-Za-z]:\/.*)$/;

/**
 * Converts a `file://` URI (or raw path string) from OS `onFileDrop` / `Clipboard.readFiles()`
 * into a local filesystem path suitable for shell escaping.
 */
export function fileUriToLocalPath(raw: string, isWindows = false): string {
  const trimmed = raw.trim();
  if (!trimmed) return "";
  if (/^https?:\/\//i.test(trimmed)) return "";
  if (!trimmed.toLowerCase().startsWith("file://")) {
    return trimmed;
  }

  let withoutScheme = trimmed.slice("file://".length);
  // Handle `file://localhost/...`
  if (withoutScheme.toLowerCase().startsWith("localhost/")) {
    withoutScheme = withoutScheme.slice("localhost".length);
  }

  let decoded: string;
  try {
    decoded = decodeURIComponent(withoutScheme);
  } catch {
    decoded = withoutScheme;
  }

  // UNC share (`file://server/share/file` -> `\\server\share\file`)
  if (!decoded.startsWith("/")) {
    return `\\\\${decoded.replace(/\//g, "\\")}`;
  }

  const driveMatch = WINDOWS_FILE_URI_DRIVE_RE.exec(decoded);
  if (driveMatch) {
    return driveMatch[1].replace(/\//g, "\\");
  }

  return isWindows ? decoded.replace(/\//g, "\\") : decoded;
}

/**
 * Extracts local file paths from NSH `onFileDrop` event payloads (`uris` first, then `files`).
 */
export function extractFileDropPaths(
  event: {
    uris?: readonly string[] | null;
    files?: readonly { name?: string | null; path?: string | null }[] | null;
  },
  isWindows = false,
): string[] {
  const paths: string[] = [];
  if (Array.isArray(event.uris)) {
    for (const uri of event.uris) {
      if (typeof uri !== "string") continue;
      const converted = fileUriToLocalPath(uri, isWindows);
      if (converted) paths.push(converted);
    }
  }
  if (paths.length === 0 && Array.isArray(event.files)) {
    for (const item of event.files) {
      if (!item) continue;
      const candidate = typeof item.path === "string" && item.path.trim() ? item.path : item.name;
      if (typeof candidate === "string" && candidate.trim()) {
        paths.push(candidate.trim());
      }
    }
  }
  return paths;
}

const BRACKETED_PASTE_START = "\x1b[200~";
const BRACKETED_PASTE_END = "\x1b[201~";

/**
 * Wraps pasted text in bracketed paste markers when the active shell/program enabled
 * DECSET `?2004`, stripping any embedded end-marker to prevent paste breakout injection.
 */
export function encodeTerminalPaste(text: string, bracketedPaste: boolean): string {
  if (!text || !bracketedPaste) return text;
  const sanitized = text.split(BRACKETED_PASTE_END).join("[201~");
  return `${BRACKETED_PASTE_START}${sanitized}${BRACKETED_PASTE_END}`;
}

/**
 * Tracks DECSET `?2004h` / DECRST `?2004l` transitions across PTY output/replay chunks.
 */
export function detectBracketedPasteMode(chunk: string, current: boolean): boolean {
  if (!chunk) return current;
  const enableIdx = chunk.lastIndexOf("\x1b[?2004h");
  const disableIdx = chunk.lastIndexOf("\x1b[?2004l");
  if (enableIdx < 0 && disableIdx < 0) return current;
  return enableIdx > disableIdx;
}

/**
 * Returns the scoped Find shortcut for Terminal panes (`Cmd+F` on macOS,
 * `Ctrl+Shift+F` on Windows/Linux so `Ctrl+F` stays free for readline/vim/nano).
 */
export function terminalFindShortcut(os: string): string {
  return os === "macos" || os === "ios" ? "mod+f" : "ctrl+shift+f";
}

/**
 * Selects the ordered surviving terminals and best active target on mount / reconnect recovery.
 */
export function selectSurvivingTerminals<T extends { terminalId: string; alive: boolean }>(
  terminals: readonly T[],
  preferredTerminalId?: string | null,
): { tabs: T[]; active: T | null } {
  if (terminals.length === 0) {
    return { tabs: [], active: null };
  }
  const alive = terminals.filter((t) => t.alive);
  const tabs = alive.length > 0 ? [...alive] : [...terminals];
  const preferred = preferredTerminalId
    ? tabs.find((t) => t.terminalId === preferredTerminalId) ?? null
    : null;
  return {
    tabs,
    active: preferred ?? tabs[0] ?? null,
  };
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

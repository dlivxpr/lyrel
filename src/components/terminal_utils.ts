/**
 * Pure helpers for the cross-platform Terminal pane:
 * - Clickable HTTP(S) URL and workspace-relative path (`path:line(:col)`) detection
 * - Rendered terminal text search (line/col match indexing & wrap navigation)
 * - Shell-safe file drop/paste path escaping (POSIX, PowerShell, cmd)
 * - Mobile accessory synthetic key encoding (`Esc`, `Tab`, `Ctrl`, arrows)
 */
import { t } from "nsh/i18n";
import type {
  TerminalBlockedKind,
  TerminalProgramStatusSummary,
} from "../store/workspace_tabs_store";

export type { TerminalBlockedKind, TerminalProgramStatusSummary };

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

/** Normalizes a raw `blockedKind` string into a valid OSC 7501 blocked kind or `null`. */
export function normalizeBlockedKind(
  raw: string | null | undefined,
): TerminalBlockedKind | null {
  if (raw === "permission" || raw === "question" || raw === "auth") {
    return raw;
  }
  return null;
}

/** Formats the localized user-facing label for an OSC 7501 blocked reason kind. */
export function formatBlockedKindLabel(kind: TerminalBlockedKind): string {
  switch (kind) {
    case "permission":
      return t("terminal.programStatus.blockedPermission");
    case "question":
      return t("terminal.programStatus.blockedQuestion");
    case "auth":
      return t("terminal.programStatus.blockedAuth");
  }
}

/** Validates and clamps an OSC 7501 progress percentage (`0..=100`), returning `null` if invalid. */
export function normalizeProgramProgress(raw: number | null | undefined): number | null {
  if (typeof raw !== "number" || !Number.isFinite(raw)) return null;
  if (raw < 0 || raw > 100) return null;
  return Math.round(raw);
}

/** Returns the shared Lucide icon name for an OSC 7501 blocked kind. */
export function blockedKindIcon(
  kind: TerminalBlockedKind,
): "shield-alert" | "help-circle" | "lock" {
  switch (kind) {
    case "permission":
      return "shield-alert";
    case "question":
      return "help-circle";
    case "auth":
      return "lock";
  }
}

/** Extracts a normalized compact OSC 7501 summary if any program-status field is active. */
export function extractTerminalProgramStatus(
  term:
    | {
        readonly activityState?: string;
        readonly requiresAttention?: boolean;
        readonly attentionReason?: string | null;
        readonly programApp?: string | null;
        readonly blockedKind?: string | null;
        readonly progress?: number | null;
        readonly statusMessage?: string | null;
        readonly statusTitle?: string | null;
      }
    | null
    | undefined,
): TerminalProgramStatusSummary | null {
  if (!term) return null;
  const programApp = typeof term.programApp === "string" && term.programApp.trim().length > 0
    ? term.programApp.trim()
    : null;
  const blockedKind = normalizeBlockedKind(term.blockedKind);
  const progress = normalizeProgramProgress(term.progress);
  const statusTitle = typeof term.statusTitle === "string" && term.statusTitle.trim().length > 0
    ? term.statusTitle.trim()
    : null;
  const statusMessage =
    typeof term.statusMessage === "string" && term.statusMessage.trim().length > 0
      ? term.statusMessage.trim()
      : null;
  if (!programApp && !blockedKind && progress === null && !statusTitle && !statusMessage) {
    return null;
  }
  return {
    activityState: term.activityState,
    requiresAttention: term.requiresAttention,
    attentionReason: term.attentionReason ?? null,
    programApp,
    blockedKind,
    progress,
    statusMessage,
    statusTitle,
  };
}

/** Formats a compact tooltip string summarizing app, blocked reason, title, message, and progress. */
export function formatProgramStatusTooltip(
  summary: TerminalProgramStatusSummary | null | undefined,
  blockedLabel?: string | null,
): string | null {
  if (!summary) return null;
  const headParts: string[] = [];
  if (summary.programApp) headParts.push(summary.programApp);
  if (blockedLabel) headParts.push(blockedLabel);
  if (summary.statusTitle) headParts.push(summary.statusTitle);
  if (typeof summary.progress === "number") headParts.push(`${summary.progress}%`);
  const head = headParts.join(" · ");
  const msg = summary.statusMessage?.trim() || "";
  if (head && msg) return `${head} — ${msg}`;
  if (head) return head;
  if (msg) return msg;
  return null;
}

/** Parsed payload from a Paseo-compatible `terminals_changed` stream event (`kind: "changed"`). */
export interface ParsedTerminalChangedPayload {
  readonly terminalId?: string;
  readonly removed: boolean;
  readonly terminal?: {
    readonly terminalId?: string;
    readonly title?: string;
    readonly cwd: string | null;
    readonly rows?: number;
    readonly cols?: number;
    readonly alive?: boolean;
    readonly exitCode?: number | null;
    readonly latestRevision?: number;
    readonly activityState?: string;
    readonly requiresAttention?: boolean;
    readonly attentionReason?: string | null;
    readonly lastExitCode?: number | null;
    readonly programApp: string | null;
    readonly blockedKind: TerminalBlockedKind | null;
    readonly progress: number | null;
    readonly statusMessage: string | null;
    readonly statusTitle: string | null;
  };
}

function optTrimmedStr(v: unknown): string | null {
  if (typeof v !== "string") return null;
  const trimmed = v.trim();
  return trimmed.length > 0 ? trimmed : null;
}

/**
 * Safely parses the JSON `data` string attached to a `TerminalStreamEventDto { kind: "changed" }`
 * emitted for `terminals_changed` broadcasts.
 *
 * When `payload.terminal` is present and omits optional fields (`cwd`, `programApp`,
 * `blockedKind`, `progress`, `statusMessage`, `statusTitle`), they resolve to `null` so
 * cleared server-side state cleanly resets the UI.
 */
export function parseTerminalChangedPayload(
  raw: string | null | undefined,
): ParsedTerminalChangedPayload | null {
  if (!raw) return null;
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return null;
  }
  if (!parsed || typeof parsed !== "object") return null;
  const obj = parsed as Record<string, unknown>;
  const terminalId = typeof obj.terminalId === "string" ? obj.terminalId : undefined;
  const removed = obj.removed === true;
  const rawTerm = obj.terminal;
  if (!rawTerm || typeof rawTerm !== "object") {
    return { terminalId, removed };
  }
  const t = rawTerm as Record<string, unknown>;
  const rawCwd = typeof t.cwd === "string" ? t.cwd.trim() : "";
  const requiresAttention =
    typeof t.requiresAttention === "boolean" ? t.requiresAttention : undefined;
  const attentionReason =
    typeof t.attentionReason === "string"
      ? t.attentionReason
      : t.attentionReason === null || requiresAttention === false
        ? null
        : undefined;
  return {
    terminalId,
    removed,
    terminal: {
      terminalId: typeof t.terminalId === "string" ? t.terminalId : terminalId,
      title: typeof t.title === "string" ? t.title : undefined,
      cwd: rawCwd.length > 0 ? rawCwd : null,
      rows: typeof t.rows === "number" ? t.rows : undefined,
      cols: typeof t.cols === "number" ? t.cols : undefined,
      alive: typeof t.alive === "boolean" ? t.alive : undefined,
      exitCode:
        typeof t.exitCode === "number" ? t.exitCode : t.exitCode === null ? null : undefined,
      latestRevision: typeof t.latestRevision === "number" ? t.latestRevision : undefined,
      activityState: typeof t.activityState === "string" ? t.activityState : undefined,
      requiresAttention,
      attentionReason,
      lastExitCode:
        typeof t.lastExitCode === "number"
          ? t.lastExitCode
          : t.lastExitCode === null
            ? null
            : undefined,
      programApp: optTrimmedStr(t.programApp),
      blockedKind: normalizeBlockedKind(typeof t.blockedKind === "string" ? t.blockedKind : null),
      progress: normalizeProgramProgress(typeof t.progress === "number" ? t.progress : null),
      statusMessage: optTrimmedStr(t.statusMessage),
      statusTitle: optTrimmedStr(t.statusTitle),
    },
  };
}

/**
 * Resolves the working directory for splitting or spawning a sibling terminal from an active
 * terminal: prefers the active terminal's latest non-empty synced `cwd`, safely falling back to
 * the owning **Workspace** root directory when unknown or cleared.
 */
export function resolveInheritedTerminalCwd(
  activeCwd: string | null | undefined,
  workspaceRootCwd: string,
): string {
  const trimmed = typeof activeCwd === "string" ? activeCwd.trim() : "";
  return trimmed.length > 0 ? trimmed : workspaceRootCwd;
}

/**
 * Formats a compact working directory label for toolbar/tab chips while keeping the full path
 * available in tooltips and accessible labels.
 */
export function formatCompactCwdLabel(cwd: string | null | undefined): string | null {
  if (typeof cwd !== "string") return null;
  const trimmed = cwd.trim();
  if (!trimmed) return null;
  if (trimmed === "/" || /^[A-Za-z]:[\\/]?$/.test(trimmed)) {
    return trimmed;
  }
  const normalized = trimmed.replace(/[\\/]+$/, "");
  const parts = normalized.split(/[\\/]+/).filter((part) => part.length > 0);
  if (parts.length <= 2) {
    return trimmed;
  }
  return `…/${parts.slice(-2).join("/")}`;
}

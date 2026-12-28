/**
 * Centralized allowlist policy for inbound external URLs (`lyrel://`,
 * backwards-compatible `paseo://` pairing invitations) and Desktop
 * `singleInstance` `secondInstance` / `openFiles` launch arguments.
 */
import { signal } from "nsh";
import { redactSecretsInMessage } from "../runtime/errors";
import { isValidOpaqueId, parseDeepLink, parseRoute, type AppRoute } from "./routes";

export type ExternalProtocolRejectReason =
  | "empty"
  | "control_char"
  | "too_long"
  | "disallowed_scheme"
  | "traversal"
  | "backslash_in_url"
  | "command_execution_rejected"
  | "disallowed_action"
  | "invalid_route"
  | "invalid_pairing_link"
  | "invalid_directory";

export type ExternalProtocolAction =
  | {
      readonly kind: "navigate";
      readonly route: AppRoute;
      readonly source: "lyrel-url" | "launch-route";
    }
  | {
      readonly kind: "pair-invite";
      readonly scheme: "lyrel" | "paseo";
      readonly rawUrl: string;
      readonly inviteCode?: string;
      readonly source: "lyrel-url" | "paseo-compat";
    }
  | {
      readonly kind: "open-project";
      readonly dirPath: string;
      readonly source: "second-instance" | "open-files" | "lyrel-url";
    };

export type ExternalProtocolDecision =
  | { readonly allowed: true; readonly action: ExternalProtocolAction }
  | {
      readonly allowed: false;
      readonly reason: ExternalProtocolRejectReason;
      readonly raw: string;
    };

const MAX_URL_LEN = 2048;
const MAX_DIR_PATH_LEN = 4096;
const ALLOWED_URL_SCHEMES = new Set(["lyrel", "paseo"]);
const COMMAND_EXEC_PATH_SEGMENTS = new Set([
  "exec",
  "cmd",
  "run-cmd",
  "shell",
  "eval",
  "spawn",
  "powershell",
  "bash",
  "sh",
]);
const COMMAND_EXEC_QUERY_KEYS = new Set(["cmd", "exec", "eval", "shell", "command", "args"]);
const COMMAND_EXEC_FLAGS = new Set([
  "--exec",
  "--cmd",
  "--eval",
  "--command",
  "--shell",
  "-e",
  "-c",
  "/c",
  "/k",
]);
const WINDOWS_DRIVE_RE = /^[a-zA-Z]:[/\\]/;
const URL_SCHEME_PREFIX_RE = /^([a-zA-Z][a-zA-Z0-9+.-]*):/;

const pendingExternalActionSignal = signal<ExternalProtocolAction | null>(null);

/** Reactive accessor for the latest validated external action awaiting shell consumption. */
export function pendingExternalAction(): ExternalProtocolAction | null {
  return pendingExternalActionSignal();
}

/** Records a validated external protocol or launch action for shell/settings consumption. */
export function recordPendingExternalAction(action: ExternalProtocolAction): void {
  pendingExternalActionSignal.set(action);
}

/** Atomically reads and clears the pending external action, if any. */
export function consumePendingExternalAction(): ExternalProtocolAction | null {
  const current = pendingExternalActionSignal();
  if (current) {
    pendingExternalActionSignal.set(null);
  }
  return current;
}

/** Clears any pending external action (primarily used in tests). */
export function clearPendingExternalAction(): void {
  pendingExternalActionSignal.set(null);
}

function hasControlChars(input: string): boolean {
  for (let i = 0; i < input.length; i++) {
    const code = input.charCodeAt(i);
    if (code < 0x20 || code === 0x7f) return true;
  }
  return false;
}

function hasShellMetachars(input: string): boolean {
  return /[`;|&$><]/.test(input);
}

function safeDecode(input: string): string | null {
  try {
    return decodeURIComponent(input);
  } catch {
    return null;
  }
}

function reject(reason: ExternalProtocolRejectReason, raw: string): ExternalProtocolDecision {
  return {
    allowed: false,
    reason,
    raw: redactSecretsInMessage(raw),
  };
}

function parseQueryPairs(queryPart: string): Map<string, string> | null {
  const out = new Map<string, string>();
  if (!queryPart) return out;
  for (const part of queryPart.split("&")) {
    if (!part) continue;
    const eq = part.indexOf("=");
    const rawKey = eq >= 0 ? part.slice(0, eq) : part;
    const rawVal = eq >= 0 ? part.slice(eq + 1) : "";
    const key = safeDecode(rawKey.replace(/\+/g, " "));
    const val = safeDecode(rawVal.replace(/\+/g, " "));
    if (key === null || val === null) return null;
    if (hasControlChars(key) || hasControlChars(val)) return null;
    out.set(key, val);
  }
  return out;
}

/**
 * Evaluates an inbound external URL (`lyrel://` deep link or pairing link,
 * or backwards-compatible `paseo://` pairing invitation link) against the
 * centralized allowlist policy.
 */
export function evaluateExternalUrl(rawUrl: string): ExternalProtocolDecision {
  if (!rawUrl || typeof rawUrl !== "string") return reject("empty", "");
  if (rawUrl.length > MAX_URL_LEN) return reject("too_long", rawUrl.slice(0, 128));
  if (hasControlChars(rawUrl)) return reject("control_char", rawUrl);

  const trimmed = rawUrl.trim();
  if (!trimmed) return reject("empty", "");

  const schemeMatch = URL_SCHEME_PREFIX_RE.exec(trimmed);
  if (!schemeMatch) return reject("disallowed_scheme", trimmed);

  const scheme = schemeMatch[1].toLowerCase();
  if (!ALLOWED_URL_SCHEMES.has(scheme)) {
    return reject("disallowed_scheme", trimmed);
  }

  const expectedPrefix = `${schemeMatch[1]}://`;
  if (!trimmed.startsWith(expectedPrefix)) {
    return reject("invalid_route", trimmed);
  }

  const rest = trimmed.slice(expectedPrefix.length);
  const qIdx = rest.indexOf("?");
  const hashIdx = rest.indexOf("#");
  const endPath =
    qIdx >= 0 && hashIdx >= 0
      ? Math.min(qIdx, hashIdx)
      : qIdx >= 0
        ? qIdx
        : hashIdx >= 0
          ? hashIdx
          : rest.length;
  const pathPart = rest.slice(0, endPath);
  const queryPart =
    qIdx >= 0
      ? rest.slice(qIdx + 1, hashIdx >= 0 && hashIdx > qIdx ? hashIdx : rest.length)
      : "";
  const fragmentPart = hashIdx >= 0 ? rest.slice(hashIdx + 1) : "";

  if (pathPart.includes("\\") || /%5c/i.test(pathPart)) {
    return reject("backslash_in_url", trimmed);
  }

  const segments = pathPart.split("/").filter((s) => s.length > 0);
  for (const seg of segments) {
    const decodedSeg = safeDecode(seg);
    if (decodedSeg === null) return reject("invalid_route", trimmed);
    if (hasControlChars(decodedSeg)) return reject("control_char", trimmed);
    if (decodedSeg.includes("\\")) return reject("backslash_in_url", trimmed);
    if (decodedSeg === ".." || decodedSeg.includes("..")) {
      return reject("traversal", trimmed);
    }
  }

  const firstSeg = (segments[0] ? safeDecode(segments[0]) ?? "" : "").toLowerCase();
  const isOpenProjectUrl = scheme === "lyrel" && firstSeg === "open-project";

  // Reject backslashes in query/fragment for all routes except `lyrel://open-project?dir=...`,
  // which validates the decoded path via `validateProjectDirectoryPath`.
  if (!isOpenProjectUrl) {
    if (
      queryPart.includes("\\") ||
      /%5c/i.test(queryPart) ||
      fragmentPart.includes("\\") ||
      /%5c/i.test(fragmentPart)
    ) {
      return reject("backslash_in_url", trimmed);
    }
    const decodedFull = safeDecode(rest);
    if (decodedFull !== null) {
      if (hasControlChars(decodedFull)) return reject("control_char", trimmed);
      if (decodedFull.includes("\\")) return reject("backslash_in_url", trimmed);
    }
  } else {
    const decodedQuery = safeDecode(queryPart);
    if (decodedQuery !== null && hasControlChars(decodedQuery)) {
      return reject("control_char", trimmed);
    }
  }

  const queryParams = parseQueryPairs(queryPart);
  if (queryParams === null) {
    return reject("control_char", trimmed);
  }

  if (firstSeg && COMMAND_EXEC_PATH_SEGMENTS.has(firstSeg)) {
    if (scheme === "paseo") {
      return reject("disallowed_action", trimmed);
    }
    return reject("command_execution_rejected", trimmed);
  }

  for (const key of queryParams.keys()) {
    if (COMMAND_EXEC_QUERY_KEYS.has(key.toLowerCase())) {
      return reject("command_execution_rejected", trimmed);
    }
  }

  // Pairing invitations are allowed for both `lyrel://` and backwards-compat `paseo://`,
  // supporting query (`?invite=`), path (`/pair/<code>`), and fragment (`#offer=` / `#connect=`).
  if (firstSeg === "pair" || firstSeg === "invite") {
    const pathCode = segments.length >= 2 ? safeDecode(segments[1]) ?? undefined : undefined;
    const queryCode =
      queryParams.get("invite") ?? queryParams.get("code") ?? queryParams.get("token");
    const fragParams = fragmentPart ? parseQueryPairs(fragmentPart) : null;
    const fragOffer = fragParams?.get("offer") ?? fragParams?.get("connect") ?? undefined;
    const inviteCode = queryCode || pathCode;

    if (fragOffer && fragOffer.trim().length > 0 && segments.length <= 1) {
      return {
        allowed: true,
        action: {
          kind: "pair-invite",
          scheme: scheme as "lyrel" | "paseo",
          rawUrl: trimmed,
          inviteCode: fragOffer.trim(),
          source: scheme === "paseo" ? "paseo-compat" : "lyrel-url",
        },
      };
    }

    if (!inviteCode || !isValidOpaqueId(inviteCode) || segments.length > 2) {
      return reject("invalid_pairing_link", trimmed);
    }

    return {
      allowed: true,
      action: {
        kind: "pair-invite",
        scheme: scheme as "lyrel" | "paseo",
        rawUrl: trimmed,
        inviteCode,
        source: scheme === "paseo" ? "paseo-compat" : "lyrel-url",
      },
    };
  }

  // `lyrel://open-project?dir=<encoded>` emitted by CLI wake-up (`dispatch_open_project`).
  if (isOpenProjectUrl) {
    const rawDir = queryParams.get("dir");
    if (!rawDir) return reject("invalid_directory", trimmed);
    const normalizedDir = /^\\\\\?\\[a-zA-Z]:[/\\]/.test(rawDir)
      ? rawDir.slice(4)
      : rawDir;
    const validated = validateProjectDirectoryPath(normalizedDir);
    if (!validated.ok) return reject(validated.reason, trimmed);
    return {
      allowed: true,
      action: {
        kind: "open-project",
        dirPath: validated.path,
        source: "lyrel-url",
      },
    };
  }

  // Backwards-compat `paseo://` links are restricted to pairing invitations only.
  if (scheme === "paseo") {
    return reject("disallowed_action", trimmed);
  }

  const route = parseDeepLink(trimmed);
  if (!route) return reject("invalid_route", trimmed);

  return {
    allowed: true,
    action: {
      kind: "navigate",
      route,
      source: "lyrel-url",
    },
  };
}

/**
 * Validates a Desktop project directory path handed in via `secondInstance` or `openFiles`.
 * Accepts absolute Windows drive paths (`C:\...`, `C:/...`) and POSIX paths (`/...`);
 * rejects relative paths, UNC paths, traversal segments, control chars, schemes, and shell metacharacters.
 */
export function validateProjectDirectoryPath(
  rawPath: string,
): { ok: true; path: string } | { ok: false; reason: ExternalProtocolRejectReason } {
  if (!rawPath || typeof rawPath !== "string") {
    return { ok: false, reason: "empty" };
  }
  if (rawPath.length > MAX_DIR_PATH_LEN) {
    return { ok: false, reason: "too_long" };
  }
  if (hasControlChars(rawPath)) {
    return { ok: false, reason: "control_char" };
  }

  const trimmed = rawPath.trim();
  if (!trimmed) return { ok: false, reason: "empty" };
  if (trimmed.startsWith("-")) {
    return { ok: false, reason: "command_execution_rejected" };
  }
  if (hasShellMetachars(trimmed)) {
    return { ok: false, reason: "command_execution_rejected" };
  }

  // Reject URL schemes (excluding Windows drive prefixes like `C:\` or `D:/`).
  if (!WINDOWS_DRIVE_RE.test(trimmed) && URL_SCHEME_PREFIX_RE.test(trimmed)) {
    return { ok: false, reason: "disallowed_scheme" };
  }

  // Reject UNC paths (`\\server\share` or `//server/share`).
  if (trimmed.startsWith("\\\\") || trimmed.startsWith("//")) {
    return { ok: false, reason: "invalid_directory" };
  }

  const isAbsolute = WINDOWS_DRIVE_RE.test(trimmed) || trimmed.startsWith("/");
  if (!isAbsolute) {
    return { ok: false, reason: "invalid_directory" };
  }

  const parts = trimmed.split(/[/\\]/);
  for (const part of parts) {
    if (part === "..") {
      return { ok: false, reason: "traversal" };
    }
  }

  return { ok: true, path: trimmed };
}

/**
 * Evaluates untrusted Desktop `secondInstance` launch arguments (`args` + optional `cwd`)
 * through the centralized external protocol policy.
 */
export function evaluateSecondInstance(
  args: readonly string[],
  cwd?: string,
): ExternalProtocolDecision {
  if (!args || args.length === 0) {
    return reject("empty", "");
  }

  // Pre-scan all arguments so a valid first path cannot mask a later control char or exec flag.
  for (const arg of args) {
    if (!arg || typeof arg !== "string") continue;
    if (hasControlChars(arg)) {
      return reject("control_char", arg);
    }
    const lowered = arg.trim().toLowerCase();
    if (
      COMMAND_EXEC_FLAGS.has(lowered) ||
      lowered.startsWith("--exec=") ||
      lowered.startsWith("--cmd=") ||
      lowered.startsWith("--eval=") ||
      lowered.startsWith("--command=") ||
      lowered.startsWith("--shell=")
    ) {
      return reject("command_execution_rejected", arg);
    }
  }

  for (let i = 0; i < args.length; i++) {
    const arg = args[i];
    if (!arg || typeof arg !== "string") continue;

    if (arg === "--route" && i + 1 < args.length) {
      const next = args[i + 1];
      if (!next || hasControlChars(next)) return reject("control_char", next ?? "");
      if (next.includes("\\") || /%5c/i.test(next)) return reject("backslash_in_url", next);
      if (next.includes("..")) return reject("traversal", next);
      const route = parseRoute(next);
      return route
        ? { allowed: true, action: { kind: "navigate", route, source: "launch-route" } }
        : reject("invalid_route", next);
    }

    if (arg.startsWith("--route=")) {
      const value = arg.slice("--route=".length);
      if (hasControlChars(value)) return reject("control_char", value);
      if (value.includes("\\") || /%5c/i.test(value)) return reject("backslash_in_url", value);
      if (value.includes("..")) return reject("traversal", value);
      const route = parseRoute(value);
      return route
        ? { allowed: true, action: { kind: "navigate", route, source: "launch-route" } }
        : reject("invalid_route", value);
    }

    const trimmed = arg.trim();
    // Skip Windows executable argv[0] when OS forwards full command line to secondInstance.
    if (i === 0 && /\.exe$/i.test(trimmed) && args.length > 1) {
      continue;
    }
    if (!WINDOWS_DRIVE_RE.test(trimmed) && URL_SCHEME_PREFIX_RE.test(trimmed)) {
      return evaluateExternalUrl(trimmed);
    }

    if (trimmed === "." && cwd) {
      const checkedCwd = validateProjectDirectoryPath(cwd);
      return checkedCwd.ok
        ? {
            allowed: true,
            action: { kind: "open-project", dirPath: checkedCwd.path, source: "second-instance" },
          }
        : reject(checkedCwd.reason, cwd);
    }

    const checkedDir = validateProjectDirectoryPath(trimmed);
    if (checkedDir.ok) {
      return {
        allowed: true,
        action: { kind: "open-project", dirPath: checkedDir.path, source: "second-instance" },
      };
    }

    if (i === args.length - 1) {
      return reject(checkedDir.reason, trimmed);
    }
  }

  return reject("empty", args.join(" "));
}

/**
 * Evaluates Desktop/Mobile `openFiles` paths through the centralized policy.
 * Allows validated deep links (`lyrel://` / `paseo://` pairing) or validated absolute directory paths.
 */
export function evaluateOpenFiles(paths: readonly string[]): ExternalProtocolDecision {
  const first = paths[0];
  if (!first || typeof first !== "string") return reject("empty", "");
  if (hasControlChars(first)) return reject("control_char", first);

  const trimmed = first.trim();
  if (!WINDOWS_DRIVE_RE.test(trimmed) && URL_SCHEME_PREFIX_RE.test(trimmed)) {
    return evaluateExternalUrl(trimmed);
  }

  const checkedDir = validateProjectDirectoryPath(trimmed);
  if (!checkedDir.ok) {
    return reject(checkedDir.reason, trimmed);
  }

  return {
    allowed: true,
    action: {
      kind: "open-project",
      dirPath: checkedDir.path,
      source: "open-files",
    },
  };
}

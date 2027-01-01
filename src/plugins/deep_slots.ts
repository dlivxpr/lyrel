/**
 * Deep client plugin interaction slots layered cleanly on top of `slots.ts`'s
 * `registerDeepSlot` seam and the app's single global `commandBus`.
 *
 * Security & fault-isolation invariants:
 * - Commands, Actions, and remappable Keybindings execute strictly through
 *   `commandBus` (single source of truth; zero duplicate mutation logic).
 * - Markdown `RegExp` matchers validate length, portable flags, backreferences,
 *   lookbehinds, and nested-quantifier / catastrophic ReDoS patterns before compiling.
 * - Attachment sources strictly require serializable icon descriptors
 *   (`{ kind: "lucide", name }` or `{ kind: "svg", sha256 }`) and HARD REJECT
 *   functions or component/JSX references with stable code `non_serializable_icon`.
 * - Timeline `type: "plugin"` cards enforce a hard `64 KiB` (`65536` bytes) real
 *   UTF-8 byte budget on `data`, matching by `kind` + `version` + schema check.
 * - Code block renderers resolve languages case-insensitively, receive
 *   `"streaming" | "complete"` phase, and fall back gracefully on `null`/`undefined`/throw.
 * - Zero `nsh/base` imports, zero raw colors, zero `eval`/`new Function`.
 */
import { batch, signal, type JSX } from "nsh";
import type { TimelineItemDto } from "lyrel-native";
import { commandBus, type CommandSource } from "../actions";
import { LUCIDE_ICONS, type IconName } from "../ui";
import { deepFreeze } from "./frozen_state";
import { registerDeepSlot } from "./slots";

/** Hard UTF-8 byte budget for one Timeline `type: "plugin"` card `data` payload (`64 KiB`). */
export const TIMELINE_PLUGIN_DATA_MAX_BYTES = 64 * 1024;

/** Maximum accepted pattern length for plugin Markdown matchers. */
export const MAX_MARKDOWN_MATCHER_PATTERN_LENGTH = 200;

/** Maximum input length scanned per Markdown matcher invocation. */
export const MAX_MARKDOWN_MATCHER_INPUT_LENGTH = 4096;

/** Maximum matches emitted per Markdown matcher invocation. */
export const MAX_MARKDOWN_MATCHER_MATCHES = 50;

const ALLOWED_REGEX_FLAGS = new Set(["g", "i", "m", "s", "u"]);
const FORBIDDEN_KEYS = new Set(["__proto__", "constructor", "prototype"]);
const SHA256_HEX_RE = /^[a-fA-F0-9]{64}$/;
const SLASH_NAME_RE = /^[a-z][a-z0-9_:-]{0,63}$/;
const SHORTCUT_RE = /^[a-zA-Z0-9+_.-]+$/;

/** Typed recoverable error carrying a stable `code` for plugin deep-slot validation failures. */
export class PluginSlotError extends Error {
  readonly code: string;

  constructor(code: string, message: string) {
    super(message);
    this.name = "PluginSlotError";
    this.code = code;
  }
}

/**
 * Computes exact UTF-8 byte length of a string (NOT UTF-16 `.length`).
 * Uses `TextEncoder` when available, with an exact surrogate-pair fallback for QuickJS.
 */
export function utf8ByteLength(text: string): number {
  if (typeof TextEncoder === "function") {
    return new TextEncoder().encode(text).byteLength;
  }
  let bytes = 0;
  for (let i = 0; i < text.length; i++) {
    const code = text.charCodeAt(i);
    if (code < 0x80) {
      bytes += 1;
    } else if (code < 0x800) {
      bytes += 2;
    } else if (code >= 0xd800 && code <= 0xdbff) {
      const next = i + 1 < text.length ? text.charCodeAt(i + 1) : 0;
      if (next >= 0xdc00 && next <= 0xdfff) {
        bytes += 4;
        i += 1;
      } else {
        // Unpaired high surrogate encodes as U+FFFD (3 UTF-8 bytes).
        bytes += 3;
      }
    } else {
      bytes += 3;
    }
  }
  return bytes;
}

function isPlainObject(value: unknown): value is Record<string, unknown> {
  if (value === null || typeof value !== "object" || Array.isArray(value)) {
    return false;
  }
  const proto = Object.getPrototypeOf(value);
  return proto === Object.prototype || proto === null;
}

function cloneJsonSafe<T>(value: T): { ok: true; value: T; serialized: string } | { ok: false; reason: string } {
  try {
    if (value === undefined) {
      return { ok: true, value: undefined as T, serialized: "" };
    }
    const serialized = JSON.stringify(value);
    if (serialized === undefined) {
      return { ok: false, reason: "Value is not JSON-serializable." };
    }
    return {
      ok: true,
      value: JSON.parse(serialized) as T,
      serialized,
    };
  } catch (err) {
    return {
      ok: false,
      reason: err instanceof Error ? err.message : String(err),
    };
  }
}

function hasForbiddenKeys(value: unknown, seen = new WeakSet<object>()): boolean {
  if (value === null || typeof value !== "object") return false;
  const obj = value as object;
  if (seen.has(obj)) return false;
  seen.add(obj);
  if (Array.isArray(obj)) {
    return obj.some((item) => hasForbiddenKeys(item, seen));
  }
  for (const key of Object.keys(obj)) {
    if (FORBIDDEN_KEYS.has(key)) return true;
    if (hasForbiddenKeys((obj as Record<string, unknown>)[key], seen)) return true;
  }
  return false;
}

// ===========================================================================
// 1. Command Center items, Actions & remappable Keybindings
// ===========================================================================

/** Scope context determining when a plugin command/action/keybinding is active. */
export type PluginCommandContext = "global" | "workspace" | "agent";

/** Canonical `commandBus` ID namespaced per plugin so plugins cannot collide. */
export function pluginCommandId(pluginId: string, id: string): string {
  const cleanPlugin = pluginId.trim();
  const cleanId = id.trim();
  if (cleanId.startsWith(`${cleanPlugin}:`)) return cleanId;
  return `${cleanPlugin}:${cleanId}`;
}

/** Maps a plugin command context to a `commandBus` `when` expression. */
export function contextToWhenPredicate(context: PluginCommandContext): string {
  switch (context) {
    case "workspace":
      return "workspace && !overlay && !terminal && !browser_guest";
    case "agent":
      return "agent && !overlay && !terminal && !browser_guest";
    case "global":
    default:
      return "!overlay && !terminal && !browser_guest";
  }
}

/** Contribution describing a plugin Command Center item or Action. */
export interface PluginCommandContribution {
  readonly id: string;
  readonly pluginId: string;
  readonly label: string | (() => string);
  readonly group?: string | (() => string);
  readonly keywords?: readonly string[];
  readonly context?: PluginCommandContext;
  readonly shortcut?: string;
  readonly disabled?: () => boolean;
  readonly checked?: () => boolean;
  readonly showInPalette?: boolean;
  readonly run: (payload?: unknown, source?: CommandSource) => void | Promise<void>;
}

/** Contribution describing a plugin Action (defaults to hidden from palette unless opted in). */
export interface PluginActionContribution extends Omit<PluginCommandContribution, "showInPalette"> {
  readonly showInPalette?: boolean;
}

/** Remappable keybinding declaration targeting a command registered on `commandBus`. */
export interface PluginKeybindingContribution {
  readonly id: string;
  readonly pluginId: string;
  readonly commandId: string;
  readonly shortcut: string;
  readonly context?: PluginCommandContext;
}

interface InternalCommandRecord {
  readonly canonicalId: string;
  readonly contribution: PluginCommandContribution;
  readonly defaultShortcut?: string;
  readonly context: PluginCommandContext;
  disposeBus: () => void;
}

const pluginCommandsSignal = signal<Record<string, InternalCommandRecord>>({});
const pluginKeybindingsSignal = signal<PluginKeybindingContribution[]>([]);
const keybindingOverridesSignal = signal<Record<string, string>>({});

function normalizeShortcut(raw: string | undefined): string | undefined {
  if (!raw) return undefined;
  const trimmed = raw.trim().toLowerCase();
  if (!trimmed || !SHORTCUT_RE.test(trimmed)) {
    throw new PluginSlotError("invalid_keybinding", `Invalid shortcut "${raw}".`);
  }
  return trimmed;
}

function resolveCommandShortcut(canonicalId: string, defaultShortcut?: string): string | undefined {
  const overrides = keybindingOverridesSignal();
  if (Object.prototype.hasOwnProperty.call(overrides, canonicalId)) {
    return overrides[canonicalId] || undefined;
  }
  const bound = pluginKeybindingsSignal().find((kb) => kb.commandId === canonicalId);
  if (bound) return bound.shortcut;
  return defaultShortcut;
}

function bindCommandToBus(
  canonicalId: string,
  contribution: PluginCommandContribution,
  context: PluginCommandContext,
  defaultShortcut?: string,
): () => void {
  const effectiveShortcut = resolveCommandShortcut(canonicalId, defaultShortcut);
  return commandBus.registerCommand({
    id: canonicalId,
    label: () =>
      typeof contribution.label === "function" ? contribution.label() : contribution.label,
    group: contribution.group
      ? () =>
          typeof contribution.group === "function"
            ? contribution.group()
            : (contribution.group as string)
      : undefined,
    keywords: contribution.keywords ? () => contribution.keywords! : undefined,
    shortcut: effectiveShortcut,
    when: contextToWhenPredicate(context),
    disabled: contribution.disabled,
    checked: contribution.checked,
    showInPalette: contribution.showInPalette !== false,
    run: contribution.run,
  });
}

function syncCommandOnBus(canonicalId: string): void {
  const rec = pluginCommandsSignal()[canonicalId];
  if (!rec) return;
  rec.disposeBus();
  rec.disposeBus = bindCommandToBus(
    rec.canonicalId,
    rec.contribution,
    rec.context,
    rec.defaultShortcut,
  );
}

/** Registers a plugin command directly on the single global `commandBus`. */
export function registerPluginCommand(contribution: PluginCommandContribution): () => void {
  const canonicalId = pluginCommandId(contribution.pluginId, contribution.id);
  const context: PluginCommandContext = contribution.context ?? "global";
  const defaultShortcut = normalizeShortcut(contribution.shortcut);

  const existing = pluginCommandsSignal()[canonicalId];
  if (existing) {
    existing.disposeBus();
  }

  const record: InternalCommandRecord = {
    canonicalId,
    contribution,
    defaultShortcut,
    context,
    disposeBus: bindCommandToBus(canonicalId, contribution, context, defaultShortcut),
  };

  pluginCommandsSignal.update((prev) => ({
    ...prev,
    [canonicalId]: record,
  }));

  const disposeDeep = registerDeepSlot({
    kind: "command",
    id: contribution.id,
    pluginId: contribution.pluginId,
    payload: Object.freeze({ canonicalId, context, shortcut: defaultShortcut }),
  });

  let disposed = false;
  return () => {
    if (disposed) return;
    disposed = true;
    disposeDeep();
    pluginCommandsSignal.update((prev) => {
      const current = prev[canonicalId];
      if (!current || current !== record) return prev;
      current.disposeBus();
      const next = { ...prev };
      delete next[canonicalId];
      return next;
    });
  };
}

/** Registers a plugin action on the single global `commandBus`. */
export function registerPluginAction(contribution: PluginActionContribution): () => void {
  const canonicalId = pluginCommandId(contribution.pluginId, contribution.id);
  const disposeCmd = registerPluginCommand({
    ...contribution,
    showInPalette: contribution.showInPalette ?? false,
  });
  const disposeDeep = registerDeepSlot({
    kind: "action",
    id: contribution.id,
    pluginId: contribution.pluginId,
    payload: Object.freeze({ canonicalId, context: contribution.context ?? "global" }),
  });
  return () => {
    disposeDeep();
    disposeCmd();
  };
}

/** Registers a default keybinding targeting a command on `commandBus` (user-remappable). */
export function registerPluginKeybinding(contribution: PluginKeybindingContribution): () => void {
  const shortcut = normalizeShortcut(contribution.shortcut);
  if (!shortcut) {
    throw new PluginSlotError("invalid_keybinding", "Keybinding shortcut is required.");
  }
  const canonicalTarget = pluginCommandsSignal()[contribution.commandId]
    ? contribution.commandId
    : pluginCommandId(contribution.pluginId, contribution.commandId);

  const normalized: PluginKeybindingContribution = Object.freeze({
    ...contribution,
    commandId: canonicalTarget,
    shortcut,
  });

  const key = `${contribution.pluginId}:${contribution.id}`;
  pluginKeybindingsSignal.update((prev) => [
    ...prev.filter((item) => `${item.pluginId}:${item.id}` !== key),
    normalized,
  ]);
  syncCommandOnBus(canonicalTarget);

  const disposeDeep = registerDeepSlot({
    kind: "keybinding",
    id: contribution.id,
    pluginId: contribution.pluginId,
    payload: normalized,
  });

  return () => {
    disposeDeep();
    pluginKeybindingsSignal.update((prev) =>
      prev.filter((item) => `${item.pluginId}:${item.id}` !== key),
    );
    syncCommandOnBus(canonicalTarget);
  };
}

/** Applies or clears a user keybinding override and updates the single global `commandBus`. */
export function setPluginKeybindingOverride(
  commandId: string,
  nextShortcut: string | null,
): void {
  const normalized = nextShortcut === null ? null : normalizeShortcut(nextShortcut) ?? null;
  keybindingOverridesSignal.update((prev) => {
    const next = { ...prev };
    if (normalized === null) {
      delete next[commandId];
    } else {
      next[commandId] = normalized;
    }
    return next;
  });
  syncCommandOnBus(commandId);
}

/** Resolves the active effective shortcut for `commandId` (override -> declaration -> default). */
export function getEffectiveKeybinding(commandId: string): string | undefined {
  const cmd = pluginCommandsSignal()[commandId];
  return resolveCommandShortcut(commandId, cmd?.defaultShortcut);
}

/** Lists all registered plugin keybindings along with their active effective shortcut. */
export function listPluginKeybindings(): readonly (PluginKeybindingContribution & {
  readonly effectiveShortcut: string | undefined;
  readonly overridden: boolean;
})[] {
  const overrides = keybindingOverridesSignal();
  return pluginKeybindingsSignal().map((kb) => ({
    ...kb,
    effectiveShortcut: resolveCommandShortcut(kb.commandId, kb.shortcut),
    overridden: Object.prototype.hasOwnProperty.call(overrides, kb.commandId),
  }));
}

/** Lists registered plugin commands with their canonical `commandBus` IDs. */
export function listPluginCommands(): readonly {
  readonly canonicalId: string;
  readonly pluginId: string;
  readonly context: PluginCommandContext;
  readonly shortcut: string | undefined;
  readonly label: string;
}[] {
  return Object.values(pluginCommandsSignal()).map((rec) => ({
    canonicalId: rec.canonicalId,
    pluginId: rec.contribution.pluginId,
    context: rec.context,
    shortcut: getEffectiveKeybinding(rec.canonicalId),
    label:
      typeof rec.contribution.label === "function"
        ? rec.contribution.label()
        : rec.contribution.label,
  }));
}

// ===========================================================================
// 2. Controlled Draft & New Workspace Handles
// ===========================================================================

/** Controlled handle letting plugins read/update composer draft fields safely. */
export interface PluginComposerDraftHandle {
  readonly getText: () => string;
  readonly setText: (next: string) => void;
  readonly appendText: (fragment: string) => void;
  readonly getOptions: () => Readonly<Record<string, unknown>>;
  readonly setOption: (key: string, value: unknown) => void;
  readonly getMetadata: () => Readonly<Record<string, unknown>>;
  readonly setMetadata: (key: string, value: unknown) => void;
}

/** Creates an isolated, prototype-safe controlled composer draft handle. */
export function createControlledComposerDraftHandle(initial?: {
  text?: string;
  options?: Record<string, unknown>;
  metadata?: Record<string, unknown>;
  onChange?: (snapshot: {
    text: string;
    options: Readonly<Record<string, unknown>>;
    metadata: Readonly<Record<string, unknown>>;
  }) => void;
}): PluginComposerDraftHandle {
  let text = typeof initial?.text === "string" ? initial.text : "";
  const options: Record<string, unknown> = { ...(initial?.options ?? {}) };
  const metadata: Record<string, unknown> = { ...(initial?.metadata ?? {}) };

  const emit = () => {
    initial?.onChange?.({
      text,
      options: deepFreeze({ ...options }),
      metadata: deepFreeze({ ...metadata }),
    });
  };

  const assertSafeKey = (key: string): string => {
    const clean = key.trim();
    if (!clean || FORBIDDEN_KEYS.has(clean)) {
      throw new PluginSlotError("forbidden_key", `Key "${key}" is not permitted.`);
    }
    return clean;
  };

  const ensureSerializable = (value: unknown): unknown => {
    const cloned = cloneJsonSafe(value);
    if (!cloned.ok) {
      throw new PluginSlotError("non_serializable_value", cloned.reason);
    }
    if (hasForbiddenKeys(cloned.value)) {
      throw new PluginSlotError("forbidden_key", "Value contains forbidden prototype keys.");
    }
    return cloned.value;
  };

  return Object.freeze({
    getText: () => text,
    setText: (next: string) => {
      if (typeof next !== "string") {
        throw new PluginSlotError("invalid_draft_text", "Draft text must be a string.");
      }
      text = next;
      emit();
    },
    appendText: (fragment: string) => {
      if (typeof fragment !== "string") {
        throw new PluginSlotError("invalid_draft_text", "Draft fragment must be a string.");
      }
      text = text ? `${text}${fragment}` : fragment;
      emit();
    },
    getOptions: () => deepFreeze({ ...options }),
    setOption: (key: string, value: unknown) => {
      options[assertSafeKey(key)] = ensureSerializable(value);
      emit();
    },
    getMetadata: () => deepFreeze({ ...metadata }),
    setMetadata: (key: string, value: unknown) => {
      metadata[assertSafeKey(key)] = ensureSerializable(value);
      emit();
    },
  });
}

/** Controlled handle letting New Workspace items configure title/options/metadata safely. */
export interface PluginNewWorkspaceHandle {
  readonly getTitle: () => string;
  readonly setTitle: (next: string) => void;
  readonly getOptions: () => Readonly<Record<string, unknown>>;
  readonly setOption: (key: string, value: unknown) => void;
  readonly getMetadata: () => Readonly<Record<string, unknown>>;
  readonly setMetadata: (key: string, value: unknown) => void;
}

/** Creates an isolated, prototype-safe controlled New Workspace handle. */
export function createControlledNewWorkspaceHandle(initial?: {
  title?: string;
  options?: Record<string, unknown>;
  metadata?: Record<string, unknown>;
  onChange?: (snapshot: {
    title: string;
    options: Readonly<Record<string, unknown>>;
    metadata: Readonly<Record<string, unknown>>;
  }) => void;
}): PluginNewWorkspaceHandle {
  const backing = createControlledComposerDraftHandle({
    text: initial?.title ?? "",
    options: initial?.options,
    metadata: initial?.metadata,
    onChange: (snap) =>
      initial?.onChange?.({
        title: snap.text,
        options: snap.options,
        metadata: snap.metadata,
      }),
  });
  return Object.freeze({
    getTitle: backing.getText,
    setTitle: backing.setText,
    getOptions: backing.getOptions,
    setOption: backing.setOption,
    getMetadata: backing.getMetadata,
    setMetadata: backing.setMetadata,
  });
}

// ===========================================================================
// 3. Client Slash Commands (`workspace` / `agent` scope)
// ===========================================================================

export type PluginSlashCommandScope = "workspace" | "agent";

export interface PluginSlashCommandContext {
  readonly args: string;
  readonly scope: PluginSlashCommandScope;
  readonly hostId: string | null;
  readonly workspaceId: string | null;
  readonly agentId: string | null;
  readonly draft: PluginComposerDraftHandle;
}

export interface PluginSlashCommandContribution {
  readonly id: string;
  readonly pluginId: string;
  readonly name: string;
  readonly description: string;
  readonly argumentHint?: string;
  readonly scope: PluginSlashCommandScope | readonly PluginSlashCommandScope[];
  readonly immediate?: boolean;
  readonly disabled?: () => boolean;
  readonly run: (ctx: PluginSlashCommandContext) => void | Promise<void>;
}

const slashCommandsSignal = signal<PluginSlashCommandContribution[]>([]);

function normalizeSlashName(raw: string): string {
  const clean = raw.trim().replace(/^\/+/, "").toLowerCase();
  if (!SLASH_NAME_RE.test(clean)) {
    throw new PluginSlotError(
      "invalid_slash_command_name",
      `Invalid slash command name "${raw}".`,
    );
  }
  return clean;
}

function scopesMatch(
  declared: PluginSlashCommandScope | readonly PluginSlashCommandScope[],
  target?: PluginSlashCommandScope,
): boolean {
  if (!target) return true;
  if (Array.isArray(declared)) return declared.includes(target);
  return declared === target;
}

/** Registers a client-side plugin slash command scoped to `workspace` and/or `agent`. */
export function registerPluginSlashCommand(contribution: PluginSlashCommandContribution): () => void {
  const name = normalizeSlashName(contribution.name);
  const normalized: PluginSlashCommandContribution = { ...contribution, name };
  const key = `${contribution.pluginId}:${contribution.id}`;

  slashCommandsSignal.update((prev) => [
    ...prev.filter((item) => `${item.pluginId}:${item.id}` !== key),
    normalized,
  ]);
  const disposeDeep = registerDeepSlot({
    kind: "slashCommand",
    id: contribution.id,
    pluginId: contribution.pluginId,
    payload: Object.freeze({ name, scope: contribution.scope, description: contribution.description }),
  });

  return () => {
    disposeDeep();
    slashCommandsSignal.update((prev) =>
      prev.filter((item) => `${item.pluginId}:${item.id}` !== key),
    );
  };
}

/** Lists registered plugin slash commands filtered by optional scope (`"workspace" | "agent"`). */
export function listPluginSlashCommands(
  scope?: PluginSlashCommandScope,
): readonly PluginSlashCommandContribution[] {
  return slashCommandsSignal().filter((cmd) => scopesMatch(cmd.scope, scope));
}

/** Executes one registered plugin slash command with scope check and error isolation. */
export async function executePluginSlashCommand(
  pluginId: string,
  commandId: string,
  ctx: PluginSlashCommandContext,
): Promise<{ readonly ok: true } | { readonly ok: false; readonly code: string; readonly message: string }> {
  const cmd = slashCommandsSignal().find(
    (c) => c.pluginId === pluginId && (c.id === commandId || c.name === commandId.replace(/^\/+/, "").toLowerCase()),
  );
  if (!cmd) {
    return { ok: false, code: "slash_command_not_found", message: `Slash command "${commandId}" not found.` };
  }
  if (!scopesMatch(cmd.scope, ctx.scope)) {
    return {
      ok: false,
      code: "slash_command_scope_mismatch",
      message: `Slash command "/${cmd.name}" is not available in "${ctx.scope}" scope.`,
    };
  }
  if (cmd.disabled?.()) {
    return {
      ok: false,
      code: "slash_command_disabled",
      message: `Slash command "/${cmd.name}" is currently disabled.`,
    };
  }
  try {
    await cmd.run(ctx);
    return { ok: true };
  } catch (err) {
    return {
      ok: false,
      code: "slash_command_failed",
      message: err instanceof Error ? err.message : String(err),
    };
  }
}

// ===========================================================================
// 4. Safe Bounded `RegExp` Markdown Matchers (ReDoS-hardened)
// ===========================================================================

export type SafeRegExpValidationResult =
  | { readonly ok: true; readonly regex: RegExp; readonly pattern: string; readonly flags: string }
  | {
      readonly ok: false;
      readonly code: "regex_too_long" | "invalid_regex_flags" | "unsafe_regex" | "invalid_regex";
      readonly message: string;
    };

/**
 * Checks structurally (in O(n) time, without backtracking) whether a regex
 * pattern contains catastrophic ReDoS constructs:
 * - backreferences (`\1`..`\9`)
 * - lookbehind assertions (`(?<=`, `(?<!`)
 * - nested quantifiers (`(a+)+`, `([a-z]+)*`, `(a*)+`, `(a{1,5}){2,}`, `((a)+)+`)
 * - repeated unbounded dot/wildcard inside a quantified group (`(.*a){10}`)
 * - overlapping alternation inside a quantified group (`(a|a)+`, `(a|aa)+`)
 */
function detectUnsafeRegexPattern(pattern: string): string | null {
  interface GroupFrame {
    hasQuantifier: boolean;
    hasWildcard: boolean;
    hasAlternation: boolean;
    startIndex: number;
    branchTexts: string[];
    currentBranch: string;
  }

  const stack: GroupFrame[] = [];
  let inCharClass = false;
  let lastAtomWasWildcard = false;

  const isQuantifierStart = (index: number): { matched: boolean; end: number; unboundedOrLarge: boolean } => {
    const ch = pattern[index];
    if (ch === "+" || ch === "*") {
      return { matched: true, end: index + 1, unboundedOrLarge: true };
    }
    if (ch === "?") {
      return { matched: true, end: index + 1, unboundedOrLarge: false };
    }
    if (ch === "{") {
      const slice = pattern.slice(index);
      const m = slice.match(/^\{(\d+)(?:,(\d*))?\}/);
      if (m) {
        const min = Number(m[1]);
        const hasComma = m[2] !== undefined;
        const maxStr = m[2] ?? "";
        const max = maxStr ? Number(maxStr) : null;
        const unboundedOrLarge = (hasComma && max === null) || min > 1 || (max !== null && max > 1);
        return { matched: true, end: index + m[0].length, unboundedOrLarge };
      }
    }
    return { matched: false, end: index, unboundedOrLarge: false };
  };

  for (let i = 0; i < pattern.length; i++) {
    const ch = pattern[i];

    if (ch === "\\") {
      if (i + 1 >= pattern.length) {
        return "Trailing escape sequence in regex.";
      }
      const next = pattern[i + 1];
      if (!inCharClass && next >= "1" && next <= "9") {
        return "Backreferences are disallowed in plugin Markdown matchers.";
      }
      if (!inCharClass && stack.length > 0) {
        stack[stack.length - 1].currentBranch += `\\${next}`;
      }
      lastAtomWasWildcard = !inCharClass && (next === "s" || next === "S" || next === "w" || next === "W" || next === "d" || next === "D");
      i += 1;
      continue;
    }

    if (inCharClass) {
      if (ch === "]") {
        inCharClass = false;
        lastAtomWasWildcard = false;
      } else if (stack.length > 0) {
        stack[stack.length - 1].currentBranch += ch;
      }
      continue;
    }

    if (ch === "[") {
      inCharClass = true;
      if (stack.length > 0) stack[stack.length - 1].currentBranch += ch;
      lastAtomWasWildcard = false;
      continue;
    }

    if (ch === "(") {
      if (pattern.startsWith("(?<=", i) || pattern.startsWith("(?<!", i)) {
        return "Lookbehind assertions are disallowed in plugin Markdown matchers.";
      }
      stack.push({
        hasQuantifier: false,
        hasWildcard: false,
        hasAlternation: false,
        startIndex: i,
        branchTexts: [],
        currentBranch: "",
      });
      lastAtomWasWildcard = false;
      continue;
    }

    if (ch === "|") {
      if (stack.length > 0) {
        const top = stack[stack.length - 1];
        top.hasAlternation = true;
        top.branchTexts.push(top.currentBranch);
        top.currentBranch = "";
      }
      lastAtomWasWildcard = false;
      continue;
    }

    if (ch === ")") {
      const closed = stack.pop();
      if (!closed) {
        return "Unmatched closing parenthesis.";
      }
      closed.branchTexts.push(closed.currentBranch);
      const q = isQuantifierStart(i + 1);
      if (q.matched && q.unboundedOrLarge) {
        if (closed.hasQuantifier) {
          return "Nested quantifiers are rejected to prevent catastrophic backtracking (ReDoS).";
        }
        if (closed.hasWildcard) {
          return "Quantified group containing wildcard tokens is rejected for ReDoS safety.";
        }
        if (closed.hasAlternation && closed.branchTexts.length >= 2) {
          // Reject duplicate or prefix-overlapping branches like (a|a)+ or (a|aa)+.
          const nonEmpty = closed.branchTexts.map((b) => b.trim());
          for (let a = 0; a < nonEmpty.length; a++) {
            for (let b = a + 1; b < nonEmpty.length; b++) {
              if (!nonEmpty[a] || !nonEmpty[b]) {
                return "Empty alternation branch inside quantified group is rejected.";
              }
              if (
                nonEmpty[a] === nonEmpty[b] ||
                nonEmpty[a].startsWith(nonEmpty[b]) ||
                nonEmpty[b].startsWith(nonEmpty[a])
              ) {
                return "Overlapping alternation inside quantified group is rejected for ReDoS safety.";
              }
            }
          }
        }
      }
      if (q.matched && stack.length > 0) {
        stack[stack.length - 1].hasQuantifier = true;
        if (closed.hasWildcard) stack[stack.length - 1].hasWildcard = true;
      } else if (stack.length > 0 && closed.hasQuantifier) {
        stack[stack.length - 1].hasQuantifier = true;
      }
      lastAtomWasWildcard = false;
      continue;
    }

    if (ch === ".") {
      lastAtomWasWildcard = true;
      if (stack.length > 0) {
        stack[stack.length - 1].hasWildcard = true;
        stack[stack.length - 1].currentBranch += ch;
      }
      continue;
    }

    const q = isQuantifierStart(i);
    if (q.matched) {
      if (stack.length > 0) {
        if (q.unboundedOrLarge) {
          stack[stack.length - 1].hasQuantifier = true;
        }
        if (lastAtomWasWildcard && q.unboundedOrLarge) {
          stack[stack.length - 1].hasWildcard = true;
        }
      }
      i = q.end - 1;
      continue;
    }

    if (stack.length > 0) {
      stack[stack.length - 1].currentBranch += ch;
    }
    lastAtomWasWildcard = false;
  }

  return null;
}

/** Validates and safely compiles a plugin Markdown matcher `RegExp`. */
export function validateSafeRegExpPattern(
  pattern: string,
  flags: string = "g",
): SafeRegExpValidationResult {
  if (typeof pattern !== "string" || pattern.trim().length === 0) {
    return {
      ok: false,
      code: "invalid_regex",
      message: "Regex pattern must be a non-empty string.",
    };
  }
  if (pattern.length > MAX_MARKDOWN_MATCHER_PATTERN_LENGTH) {
    return {
      ok: false,
      code: "regex_too_long",
      message: `Regex pattern exceeds ${MAX_MARKDOWN_MATCHER_PATTERN_LENGTH} characters.`,
    };
  }

  const seenFlags = new Set<string>();
  for (const flag of flags) {
    if (!ALLOWED_REGEX_FLAGS.has(flag) || seenFlags.has(flag)) {
      return {
        ok: false,
        code: "invalid_regex_flags",
        message: `Unsupported or duplicate regex flag "${flag}".`,
      };
    }
    seenFlags.add(flag);
  }
  // Always include 'g' when scanning Markdown text.
  if (!seenFlags.has("g")) seenFlags.add("g");
  const normalizedFlags = [...seenFlags].join("");

  const unsafeReason = detectUnsafeRegexPattern(pattern);
  if (unsafeReason) {
    return {
      ok: false,
      code: "unsafe_regex",
      message: unsafeReason,
    };
  }

  try {
    const regex = new RegExp(pattern, normalizedFlags);
    return { ok: true, regex, pattern, flags: normalizedFlags };
  } catch (err) {
    return {
      ok: false,
      code: "invalid_regex",
      message: err instanceof Error ? err.message : String(err),
    };
  }
}

export interface PluginMarkdownMatch {
  readonly pluginId: string;
  readonly matcherId: string;
  readonly start: number;
  readonly end: number;
  readonly raw: string;
  readonly groups: readonly string[];
}

export interface PluginMarkdownMatcherContribution {
  readonly id: string;
  readonly pluginId: string;
  readonly pattern: string;
  readonly flags?: string;
  readonly label?: string;
  readonly render: (match: PluginMarkdownMatch) => JSX.Element;
}

interface CompiledMarkdownMatcher extends PluginMarkdownMatcherContribution {
  readonly compiled: RegExp;
}

const markdownMatchersSignal = signal<CompiledMarkdownMatcher[]>([]);

/** Validates and registers a safe bounded `RegExp` Markdown matcher. Throws `PluginSlotError` on unsafe patterns. */
export function registerPluginMarkdownMatcher(
  contribution: PluginMarkdownMatcherContribution,
): () => void {
  const checked = validateSafeRegExpPattern(contribution.pattern, contribution.flags ?? "g");
  if (!checked.ok) {
    throw new PluginSlotError(checked.code, checked.message);
  }
  const entry: CompiledMarkdownMatcher = {
    ...contribution,
    flags: checked.flags,
    compiled: checked.regex,
  };
  const key = `${contribution.pluginId}:${contribution.id}`;
  markdownMatchersSignal.update((prev) => [
    ...prev.filter((item) => `${item.pluginId}:${item.id}` !== key),
    entry,
  ]);
  const disposeDeep = registerDeepSlot({
    kind: "markdownMatcher",
    id: contribution.id,
    pluginId: contribution.pluginId,
    payload: Object.freeze({ pattern: checked.pattern, flags: checked.flags }),
  });
  return () => {
    disposeDeep();
    markdownMatchersSignal.update((prev) =>
      prev.filter((item) => `${item.pluginId}:${item.id}` !== key),
    );
  };
}

/** Lists all registered Markdown matchers (without exposing mutable RegExp state). */
export function listPluginMarkdownMatchers(): readonly {
  readonly id: string;
  readonly pluginId: string;
  readonly pattern: string;
  readonly flags: string;
  readonly label?: string;
}[] {
  return markdownMatchersSignal().map((m) => ({
    id: m.id,
    pluginId: m.pluginId,
    pattern: m.pattern,
    flags: m.flags ?? "g",
    label: m.label,
  }));
}

/** Executes registered bounded Markdown matchers against a truncated input window. */
export function matchPluginMarkdownText(
  text: string,
): readonly (PluginMarkdownMatch & { readonly render: (m: PluginMarkdownMatch) => JSX.Element })[] {
  if (!text) return [];
  const bounded =
    text.length > MAX_MARKDOWN_MATCHER_INPUT_LENGTH
      ? text.slice(0, MAX_MARKDOWN_MATCHER_INPUT_LENGTH)
      : text;

  const out: Array<PluginMarkdownMatch & { readonly render: (m: PluginMarkdownMatch) => JSX.Element }> = [];
  for (const matcher of markdownMatchersSignal()) {
    const re = new RegExp(matcher.compiled.source, matcher.compiled.flags);
    let count = 0;
    let m: RegExpExecArray | null;
    while ((m = re.exec(bounded)) !== null && count < MAX_MARKDOWN_MATCHER_MATCHES) {
      if (m[0].length === 0) {
        re.lastIndex += 1;
        continue;
      }
      out.push({
        pluginId: matcher.pluginId,
        matcherId: matcher.id,
        start: m.index,
        end: m.index + m[0].length,
        raw: m[0],
        groups: Object.freeze(m.slice(1).map((g) => g ?? "")),
        render: matcher.render,
      });
      count += 1;
    }
  }
  return out.sort((a, b) => a.start - b.start);
}

// ===========================================================================
// 5. Composer header buttons / pills / pill items / items & New Workspace items
// ===========================================================================

export interface PluginWorkspaceHeaderMenuEntry {
  readonly id: string;
  readonly label: string;
  readonly icon?: IconName;
  readonly disabled?: boolean;
  readonly onSelect: (ctx: { hostId: string | null; workspaceId: string }) => void | Promise<void>;
}

export interface PluginWorkspaceHeaderButtonContribution {
  readonly id: string;
  readonly pluginId: string;
  readonly label: string;
  readonly icon?: IconName;
  readonly order?: number;
  readonly disabled?: () => boolean;
  readonly kind?: "action" | "menu" | "popover";
  readonly items?: readonly PluginWorkspaceHeaderMenuEntry[];
  readonly onPress?: (ctx: { hostId: string | null; workspaceId: string }) => void | Promise<void>;
  readonly renderPopover?: (ctx: {
    hostId: string | null;
    workspaceId: string;
    close: () => void;
  }) => JSX.Element;
}

export interface PluginComposerHeaderButtonContribution {
  readonly id: string;
  readonly pluginId: string;
  readonly label: string;
  readonly icon?: IconName;
  readonly order?: number;
  readonly disabled?: () => boolean;
  readonly onPress: (draft: PluginComposerDraftHandle) => void | Promise<void>;
}

export interface PluginComposerPillItemContribution {
  readonly id: string;
  readonly pluginId: string;
  readonly pillId: string;
  readonly label: string;
  readonly description?: string;
  readonly icon?: IconName;
  readonly disabled?: () => boolean;
  readonly onSelect: (draft: PluginComposerDraftHandle) => void | Promise<void>;
}

export interface PluginComposerPillContribution {
  readonly id: string;
  readonly pluginId: string;
  readonly label: string;
  readonly badge?: string | (() => string | null);
  readonly icon?: IconName;
  readonly order?: number;
  readonly disabled?: () => boolean;
  readonly items?: readonly Omit<PluginComposerPillItemContribution, "pluginId" | "pillId">[];
  readonly onPress?: (draft: PluginComposerDraftHandle) => void | Promise<void>;
}

export interface PluginComposerItemContribution {
  readonly id: string;
  readonly pluginId: string;
  readonly label: string;
  readonly order?: number;
  readonly disabled?: () => boolean;
  readonly render: (draft: PluginComposerDraftHandle) => JSX.Element;
}

export interface PluginNewWorkspaceItemContribution {
  readonly id: string;
  readonly pluginId: string;
  readonly label: string;
  readonly description?: string;
  readonly icon?: IconName;
  readonly order?: number;
  readonly disabled?: () => boolean;
  readonly onSelect: (handle: PluginNewWorkspaceHandle) => void | Promise<void>;
}

const workspaceHeaderButtonsSignal = signal<PluginWorkspaceHeaderButtonContribution[]>([]);
const composerHeaderButtonsSignal = signal<PluginComposerHeaderButtonContribution[]>([]);
const composerPillsSignal = signal<PluginComposerPillContribution[]>([]);
const composerPillItemsSignal = signal<PluginComposerPillItemContribution[]>([]);
const composerItemsSignal = signal<PluginComposerItemContribution[]>([]);
const newWorkspaceItemsSignal = signal<PluginNewWorkspaceItemContribution[]>([]);

export interface PluginWorkspaceHeaderButtonRegistration {
  (): void;
  readonly update: (
    patch: Partial<Omit<PluginWorkspaceHeaderButtonContribution, "id" | "pluginId">>,
  ) => void;
  readonly remove: () => void;
}

export function registerPluginWorkspaceHeaderButton(
  contribution: PluginWorkspaceHeaderButtonContribution,
): PluginWorkspaceHeaderButtonRegistration {
  const key = `${contribution.pluginId}:${contribution.id}`;
  workspaceHeaderButtonsSignal.update((prev) => [
    ...prev.filter((item) => `${item.pluginId}:${item.id}` !== key),
    contribution,
  ]);
  const disposeDeep = registerDeepSlot({
    kind: "composerItem",
    id: `workspaceHeader:${contribution.id}`,
    pluginId: contribution.pluginId,
    payload: Object.freeze({ id: contribution.id, label: contribution.label, role: "workspaceHeaderButton" }),
  });
  const remove = () => {
    disposeDeep();
    workspaceHeaderButtonsSignal.update((prev) =>
      prev.filter((item) => `${item.pluginId}:${item.id}` !== key),
    );
  };
  const update = (
    patch: Partial<Omit<PluginWorkspaceHeaderButtonContribution, "id" | "pluginId">>,
  ) => {
    workspaceHeaderButtonsSignal.update((prev) =>
      prev.map((item) =>
        `${item.pluginId}:${item.id}` === key ? { ...item, ...patch } : item,
      ),
    );
  };
  return Object.assign(remove, { update, remove });
}

export function updatePluginWorkspaceHeaderButton(
  pluginId: string,
  id: string,
  patch: Partial<Omit<PluginWorkspaceHeaderButtonContribution, "id" | "pluginId">>,
): void {
  const key = `${pluginId}:${id}`;
  workspaceHeaderButtonsSignal.update((prev) =>
    prev.map((item) =>
      `${item.pluginId}:${item.id}` === key ? { ...item, ...patch } : item,
    ),
  );
}

export function listPluginWorkspaceHeaderButtons(): readonly PluginWorkspaceHeaderButtonContribution[] {
  return [...workspaceHeaderButtonsSignal()].sort(
    (a, b) => (a.order ?? 100) - (b.order ?? 100) || a.pluginId.localeCompare(b.pluginId),
  );
}

export function registerPluginComposerHeaderButton(
  contribution: PluginComposerHeaderButtonContribution,
): () => void {
  const key = `${contribution.pluginId}:${contribution.id}`;
  composerHeaderButtonsSignal.update((prev) => [
    ...prev.filter((item) => `${item.pluginId}:${item.id}` !== key),
    contribution,
  ]);
  const disposeDeep = registerDeepSlot({
    kind: "composerItem",
    id: `header:${contribution.id}`,
    pluginId: contribution.pluginId,
    payload: Object.freeze({ id: contribution.id, label: contribution.label, role: "headerButton" }),
  });
  return () => {
    disposeDeep();
    composerHeaderButtonsSignal.update((prev) =>
      prev.filter((item) => `${item.pluginId}:${item.id}` !== key),
    );
  };
}

export function listPluginComposerHeaderButtons(): readonly PluginComposerHeaderButtonContribution[] {
  return [...composerHeaderButtonsSignal()].sort(
    (a, b) => (a.order ?? 100) - (b.order ?? 100) || a.pluginId.localeCompare(b.pluginId),
  );
}

export function registerPluginComposerPill(
  contribution: PluginComposerPillContribution,
): () => void {
  const key = `${contribution.pluginId}:${contribution.id}`;
  composerPillsSignal.update((prev) => [
    ...prev.filter((item) => `${item.pluginId}:${item.id}` !== key),
    contribution,
  ]);
  const disposeDeep = registerDeepSlot({
    kind: "composerPill",
    id: contribution.id,
    pluginId: contribution.pluginId,
    payload: Object.freeze({ id: contribution.id, label: contribution.label }),
  });
  return () => {
    disposeDeep();
    composerPillsSignal.update((prev) =>
      prev.filter((item) => `${item.pluginId}:${item.id}` !== key),
    );
  };
}

export function registerPluginComposerPillItem(
  contribution: PluginComposerPillItemContribution,
): () => void {
  const key = `${contribution.pluginId}:${contribution.pillId}:${contribution.id}`;
  composerPillItemsSignal.update((prev) => [
    ...prev.filter((item) => `${item.pluginId}:${item.pillId}:${item.id}` !== key),
    contribution,
  ]);
  const disposeDeep = registerDeepSlot({
    kind: "composerPill",
    id: `${contribution.pillId}:${contribution.id}`,
    pluginId: contribution.pluginId,
    payload: Object.freeze({ pillId: contribution.pillId, id: contribution.id, label: contribution.label }),
  });
  return () => {
    disposeDeep();
    composerPillItemsSignal.update((prev) =>
      prev.filter((item) => `${item.pluginId}:${item.pillId}:${item.id}` !== key),
    );
  };
}

export function listPluginComposerPills(): readonly PluginComposerPillContribution[] {
  return [...composerPillsSignal()].sort(
    (a, b) => (a.order ?? 100) - (b.order ?? 100) || a.pluginId.localeCompare(b.pluginId),
  );
}

export function listPluginComposerPillItems(
  pluginId: string,
  pillId: string,
): readonly PluginComposerPillItemContribution[] {
  const pill = composerPillsSignal().find((p) => p.pluginId === pluginId && p.id === pillId);
  const inline: PluginComposerPillItemContribution[] = (pill?.items ?? []).map((item) => ({
    ...item,
    pluginId,
    pillId,
  }));
  const external = composerPillItemsSignal().filter(
    (i) => i.pluginId === pluginId && i.pillId === pillId,
  );
  const seen = new Set<string>();
  const merged: PluginComposerPillItemContribution[] = [];
  for (const item of [...inline, ...external]) {
    if (seen.has(item.id)) continue;
    seen.add(item.id);
    merged.push(item);
  }
  return merged;
}

export function registerPluginComposerItem(
  contribution: PluginComposerItemContribution,
): () => void {
  const key = `${contribution.pluginId}:${contribution.id}`;
  composerItemsSignal.update((prev) => [
    ...prev.filter((item) => `${item.pluginId}:${item.id}` !== key),
    contribution,
  ]);
  const disposeDeep = registerDeepSlot({
    kind: "composerItem",
    id: contribution.id,
    pluginId: contribution.pluginId,
    payload: Object.freeze({ id: contribution.id, label: contribution.label, role: "item" }),
  });
  return () => {
    disposeDeep();
    composerItemsSignal.update((prev) =>
      prev.filter((item) => `${item.pluginId}:${item.id}` !== key),
    );
  };
}

export function listPluginComposerItems(): readonly PluginComposerItemContribution[] {
  return [...composerItemsSignal()].sort(
    (a, b) => (a.order ?? 100) - (b.order ?? 100) || a.pluginId.localeCompare(b.pluginId),
  );
}

export function registerPluginNewWorkspaceItem(
  contribution: PluginNewWorkspaceItemContribution,
): () => void {
  const key = `${contribution.pluginId}:${contribution.id}`;
  newWorkspaceItemsSignal.update((prev) => [
    ...prev.filter((item) => `${item.pluginId}:${item.id}` !== key),
    contribution,
  ]);
  const disposeDeep = registerDeepSlot({
    kind: "newWorkspaceItem",
    id: contribution.id,
    pluginId: contribution.pluginId,
    payload: Object.freeze({ id: contribution.id, label: contribution.label }),
  });
  return () => {
    disposeDeep();
    newWorkspaceItemsSignal.update((prev) =>
      prev.filter((item) => `${item.pluginId}:${item.id}` !== key),
    );
  };
}

export function listPluginNewWorkspaceItems(): readonly PluginNewWorkspaceItemContribution[] {
  return [...newWorkspaceItemsSignal()].sort(
    (a, b) => (a.order ?? 100) - (b.order ?? 100) || a.pluginId.localeCompare(b.pluginId),
  );
}

// ===========================================================================
// 6. Attachment sources (strictly serializable icon descriptors!)
// ===========================================================================

/** Strictly JSON-serializable attachment icon descriptor (never a function or JSX element). */
export type SerializableAttachmentIcon =
  | { readonly kind: "lucide"; readonly name: IconName }
  | { readonly kind: "svg"; readonly sha256: string };

export type AttachmentIconValidationResult =
  | { readonly ok: true; readonly icon: SerializableAttachmentIcon }
  | {
      readonly ok: false;
      readonly code: "non_serializable_icon" | "invalid_icon_name" | "invalid_svg_hash";
      readonly message: string;
    };

/**
 * Validates that a plugin attachment icon descriptor is strictly JSON-serializable.
 * Functions, React/JSX component references, objects with `$$typeof` or callable fields
 * are HARD REJECTED with `code: "non_serializable_icon"`.
 */
export function validateSerializableAttachmentIcon(icon: unknown): AttachmentIconValidationResult {
  if (typeof icon === "function") {
    return {
      ok: false,
      code: "non_serializable_icon",
      message: "Attachment icon must be a serializable descriptor, not a component or function.",
    };
  }
  if (!isPlainObject(icon)) {
    return {
      ok: false,
      code: "non_serializable_icon",
      message: "Attachment icon must be a plain serializable descriptor object.",
    };
  }
  if (Object.prototype.hasOwnProperty.call(icon, "$$typeof")) {
    return {
      ok: false,
      code: "non_serializable_icon",
      message: "Attachment icon must not be a JSX/React element reference.",
    };
  }
  for (const key of Object.keys(icon)) {
    const val = icon[key];
    if (typeof val === "function" || typeof val === "symbol") {
      return {
        ok: false,
        code: "non_serializable_icon",
        message: `Attachment icon field "${key}" is not serializable.`,
      };
    }
  }
  if (Object.getOwnPropertySymbols(icon).length > 0) {
    return {
      ok: false,
      code: "non_serializable_icon",
      message: "Attachment icon must not contain symbol properties.",
    };
  }

  if (icon.kind === "lucide") {
    const name = icon.name;
    if (typeof name !== "string" || !Object.prototype.hasOwnProperty.call(LUCIDE_ICONS, name)) {
      return {
        ok: false,
        code: "invalid_icon_name",
        message: `Unknown Lucide icon name "${String(name)}".`,
      };
    }
    return {
      ok: true,
      icon: Object.freeze({ kind: "lucide" as const, name: name as IconName }),
    };
  }

  if (icon.kind === "svg") {
    const sha = icon.sha256;
    if (typeof sha !== "string" || !SHA256_HEX_RE.test(sha)) {
      return {
        ok: false,
        code: "invalid_svg_hash",
        message: "SVG attachment icon requires a valid 64-character lowercase/uppercase hex sha256.",
      };
    }
    return {
      ok: true,
      icon: Object.freeze({ kind: "svg" as const, sha256: sha.toLowerCase() }),
    };
  }

  return {
    ok: false,
    code: "non_serializable_icon",
    message: 'Attachment icon must have kind "lucide" or "svg".',
  };
}

export interface PluginAttachmentSourceContribution {
  readonly id: string;
  readonly pluginId: string;
  readonly label: string;
  readonly description?: string;
  readonly icon: SerializableAttachmentIcon;
  readonly disabled?: () => boolean;
  readonly pick: () => Promise<{
    label: string;
    mimeType?: string;
    sizeBytes: number;
    content?: string;
    metadata?: Record<string, unknown>;
  } | null>;
}

/** Serializable persisted representation safe to store inside session drafts. */
export interface SerializedPluginAttachmentDescriptor {
  readonly sourcePluginId: string;
  readonly sourceId: string;
  readonly icon: SerializableAttachmentIcon;
  readonly label: string;
  readonly mimeType?: string;
  readonly sizeBytes: number;
  readonly content?: string;
  readonly metadata?: Readonly<Record<string, unknown>>;
}

const attachmentSourcesSignal = signal<PluginAttachmentSourceContribution[]>([]);

/** Registers a plugin attachment source after enforcing a strictly serializable icon descriptor. */
export function registerPluginAttachmentSource(
  contribution: PluginAttachmentSourceContribution,
): () => void {
  const checked = validateSerializableAttachmentIcon(contribution.icon);
  if (!checked.ok) {
    throw new PluginSlotError(checked.code, checked.message);
  }
  const normalized: PluginAttachmentSourceContribution = {
    ...contribution,
    icon: checked.icon,
  };
  const key = `${contribution.pluginId}:${contribution.id}`;
  attachmentSourcesSignal.update((prev) => [
    ...prev.filter((item) => `${item.pluginId}:${item.id}` !== key),
    normalized,
  ]);
  const disposeDeep = registerDeepSlot({
    kind: "attachmentSource",
    id: contribution.id,
    pluginId: contribution.pluginId,
    payload: Object.freeze({ id: contribution.id, label: contribution.label, icon: checked.icon }),
  });
  return () => {
    disposeDeep();
    attachmentSourcesSignal.update((prev) =>
      prev.filter((item) => `${item.pluginId}:${item.id}` !== key),
    );
  };
}

export function listPluginAttachmentSources(): readonly PluginAttachmentSourceContribution[] {
  return attachmentSourcesSignal();
}

/** Produces a guaranteed JSON-serializable attachment descriptor safe across restarts. */
export function serializePluginAttachmentDraft(
  source: Pick<PluginAttachmentSourceContribution, "pluginId" | "id" | "icon">,
  picked: {
    label: string;
    mimeType?: string;
    sizeBytes: number;
    content?: string;
    metadata?: Record<string, unknown>;
  },
): SerializedPluginAttachmentDescriptor {
  const checkedIcon = validateSerializableAttachmentIcon(source.icon);
  if (!checkedIcon.ok) {
    throw new PluginSlotError(checkedIcon.code, checkedIcon.message);
  }
  const metaClone = picked.metadata ? cloneJsonSafe(picked.metadata) : null;
  if (metaClone && !metaClone.ok) {
    throw new PluginSlotError("non_serializable_value", metaClone.reason);
  }
  return deepFreeze({
    sourcePluginId: source.pluginId,
    sourceId: source.id,
    icon: checkedIcon.icon,
    label: picked.label,
    mimeType: picked.mimeType,
    sizeBytes: picked.sizeBytes,
    content: picked.content,
    metadata: metaClone?.value,
  });
}

// ===========================================================================
// 7. Timeline Transformers & Renderers (hard `64 KiB` real UTF-8 byte budget)
// ===========================================================================

export interface PluginTimelineTransformerContribution {
  readonly id: string;
  readonly pluginId: string;
  readonly itemTypes: readonly string[];
  readonly order?: number;
  readonly transform: (item: TimelineItemDto) => TimelineItemDto | null | undefined;
}

export interface PluginTimelineRendererContext {
  readonly itemId: string;
  readonly kind: string;
  readonly version: string;
  readonly data: unknown;
  readonly byteLength: number;
  readonly title?: string;
}

export interface PluginTimelineRendererContribution {
  readonly id: string;
  readonly pluginId: string;
  readonly kind: string;
  readonly version: number | string;
  readonly validateData?: (data: unknown) => boolean | { readonly ok: boolean; readonly error?: string };
  readonly render: (ctx: PluginTimelineRendererContext) => JSX.Element;
}

export type PluginTimelineCardErrorCode =
  | "malformed_payload"
  | "missing_kind"
  | "missing_version"
  | "non_serializable_data"
  | "oversized_data"
  | "missing_renderer"
  | "version_mismatch"
  | "schema_invalid";

export type PluginTimelineCardValidation =
  | {
      readonly ok: true;
      readonly renderer: PluginTimelineRendererContribution;
      readonly kind: string;
      readonly version: string;
      readonly data: unknown;
      readonly byteLength: number;
      readonly title?: string;
    }
  | {
      readonly ok: false;
      readonly code: PluginTimelineCardErrorCode;
      readonly reason: string;
      readonly kind?: string;
      readonly version?: string;
      readonly byteLength?: number;
    };

const timelineTransformersSignal = signal<PluginTimelineTransformerContribution[]>([]);
const timelineRenderersSignal = signal<PluginTimelineRendererContribution[]>([]);

export function registerPluginTimelineTransformer(
  contribution: PluginTimelineTransformerContribution,
): () => void {
  const key = `${contribution.pluginId}:${contribution.id}`;
  timelineTransformersSignal.update((prev) => [
    ...prev.filter((item) => `${item.pluginId}:${item.id}` !== key),
    contribution,
  ]);
  const disposeDeep = registerDeepSlot({
    kind: "timelineTransformer",
    id: contribution.id,
    pluginId: contribution.pluginId,
    payload: Object.freeze({ itemTypes: [...contribution.itemTypes] }),
  });
  return () => {
    disposeDeep();
    timelineTransformersSignal.update((prev) =>
      prev.filter((item) => `${item.pluginId}:${item.id}` !== key),
    );
  };
}

export function registerPluginTimelineRenderer(
  contribution: PluginTimelineRendererContribution,
): () => void {
  const normalizedVersion = String(contribution.version).trim();
  if (!contribution.kind.trim()) {
    throw new PluginSlotError("missing_kind", "Timeline renderer kind is required.");
  }
  if (!normalizedVersion) {
    throw new PluginSlotError("missing_version", "Timeline renderer version is required.");
  }
  const entry: PluginTimelineRendererContribution = {
    ...contribution,
    kind: contribution.kind.trim(),
    version: normalizedVersion,
  };
  const key = `${contribution.pluginId}:${contribution.id}`;
  timelineRenderersSignal.update((prev) => [
    ...prev.filter((item) => `${item.pluginId}:${item.id}` !== key),
    entry,
  ]);
  const disposeDeep = registerDeepSlot({
    kind: "timelineRenderer",
    id: contribution.id,
    pluginId: contribution.pluginId,
    payload: Object.freeze({ kind: entry.kind, version: normalizedVersion }),
  });
  return () => {
    disposeDeep();
    timelineRenderersSignal.update((prev) =>
      prev.filter((item) => `${item.pluginId}:${item.id}` !== key),
    );
  };
}

/**
 * Applies registered Timeline transformers matching each item's `itemType`.
 * Faulty transformers throwing or returning malformed items are safely isolated.
 */
export function applyPluginTimelineTransformers(
  items: readonly TimelineItemDto[],
): readonly TimelineItemDto[] {
  const transformers = [...timelineTransformersSignal()].sort(
    (a, b) => (a.order ?? 100) - (b.order ?? 100) || a.pluginId.localeCompare(b.pluginId),
  );
  if (transformers.length === 0) return items;

  const out: TimelineItemDto[] = [];
  for (const item of items) {
    let current = item;
    for (const tr of transformers) {
      if (!tr.itemTypes.includes(current.itemType) && !tr.itemTypes.includes("*")) {
        continue;
      }
      try {
        const next = tr.transform(current);
        if (
          next &&
          typeof next === "object" &&
          typeof next.id === "string" &&
          next.id.length > 0 &&
          typeof next.itemType === "string" &&
          next.itemType.length > 0
        ) {
          current = next;
        }
      } catch {
        // Isolate faulty plugin transformers; preserve previous item unchanged.
      }
    }
    out.push(current);
  }
  return out;
}

/**
 * Strictly validates a `type: "plugin"` timeline card payload against:
 * 1. Well-formed object shape, `kind`, and `version`
 * 2. JSON-serializability and **hard `64 KiB` (`65536` bytes) real UTF-8 byte budget**
 * 3. Renderer match on `kind` + exact `version`
 * 4. Optional renderer schema check (`validateData`)
 */
export function validatePluginTimelineCard(rawPayload: unknown): PluginTimelineCardValidation {
  if (!isPlainObject(rawPayload)) {
    return {
      ok: false,
      code: "malformed_payload",
      reason: "Plugin timeline card payload must be a plain object.",
    };
  }
  const kind = typeof rawPayload.kind === "string" ? rawPayload.kind.trim() : "";
  if (!kind) {
    return {
      ok: false,
      code: "missing_kind",
      reason: "Plugin timeline card is missing a valid kind.",
    };
  }
  const rawVersion = rawPayload.version;
  const version =
    typeof rawVersion === "string"
      ? rawVersion.trim()
      : typeof rawVersion === "number" && Number.isFinite(rawVersion)
        ? String(rawVersion)
        : "";
  if (!version) {
    return {
      ok: false,
      code: "missing_version",
      reason: "Plugin timeline card is missing a valid version.",
      kind,
    };
  }

  const rawData = rawPayload.data;
  const cloned = cloneJsonSafe(rawData);
  if (!cloned.ok) {
    return {
      ok: false,
      code: "non_serializable_data",
      reason: cloned.reason,
      kind,
      version,
    };
  }

  const byteLength = utf8ByteLength(cloned.serialized);
  if (byteLength > TIMELINE_PLUGIN_DATA_MAX_BYTES) {
    return {
      ok: false,
      code: "oversized_data",
      reason: `Card data is ${byteLength} UTF-8 bytes, exceeding the ${TIMELINE_PLUGIN_DATA_MAX_BYTES}-byte limit.`,
      kind,
      version,
      byteLength,
    };
  }

  const allForKind = timelineRenderersSignal().filter((r) => r.kind === kind);
  if (allForKind.length === 0) {
    return {
      ok: false,
      code: "missing_renderer",
      reason: `No timeline renderer registered for kind "${kind}".`,
      kind,
      version,
      byteLength,
    };
  }

  const matched = allForKind.find((r) => String(r.version) === version);
  if (!matched) {
    return {
      ok: false,
      code: "version_mismatch",
      reason: `No timeline renderer for kind "${kind}" matches version "${version}".`,
      kind,
      version,
      byteLength,
    };
  }

  if (matched.validateData) {
    try {
      const schemaRes = matched.validateData(cloned.value);
      const valid = typeof schemaRes === "boolean" ? schemaRes : Boolean(schemaRes?.ok);
      if (!valid) {
        const detail =
          typeof schemaRes === "object" && schemaRes?.error
            ? schemaRes.error
            : `Card data failed schema validation for "${kind}@${version}".`;
        return {
          ok: false,
          code: "schema_invalid",
          reason: detail,
          kind,
          version,
          byteLength,
        };
      }
    } catch (err) {
      return {
        ok: false,
        code: "schema_invalid",
        reason: err instanceof Error ? err.message : String(err),
        kind,
        version,
        byteLength,
      };
    }
  }

  const frozenData =
    cloned.value !== null && typeof cloned.value === "object"
      ? deepFreeze(cloned.value)
      : cloned.value;

  return {
    ok: true,
    renderer: matched,
    kind,
    version,
    data: frozenData,
    byteLength,
    title: typeof rawPayload.title === "string" ? rawPayload.title : undefined,
  };
}

// ===========================================================================
// 8. Code Block Renderers (case-insensitive language + streaming/complete phase)
// ===========================================================================

export type PluginCodeBlockPhase = "streaming" | "complete";

export interface PluginCodeBlockRenderContext {
  readonly code: string;
  readonly language: string;
  readonly normalizedLanguage: string;
  readonly phase: PluginCodeBlockPhase;
  readonly meta?: string;
}

export interface PluginCodeBlockRendererContribution {
  readonly id: string;
  readonly pluginId: string;
  readonly languages: readonly string[];
  readonly order?: number;
  readonly render: (ctx: PluginCodeBlockRenderContext) => JSX.Element | null | undefined;
}

const codeBlockRenderersSignal = signal<PluginCodeBlockRendererContribution[]>([]);

/** Registers a plugin code block renderer matched case-insensitively by language. */
export function registerPluginCodeBlockRenderer(
  contribution: PluginCodeBlockRendererContribution,
): () => void {
  const normalizedLanguages = [
    ...new Set(
      contribution.languages
        .map((lang) => lang.trim().toLowerCase())
        .filter((lang) => lang.length > 0),
    ),
  ];
  if (normalizedLanguages.length === 0) {
    throw new PluginSlotError(
      "missing_languages",
      "Code block renderer must declare at least one language.",
    );
  }
  const entry: PluginCodeBlockRendererContribution = {
    ...contribution,
    languages: normalizedLanguages,
  };
  const key = `${contribution.pluginId}:${contribution.id}`;
  codeBlockRenderersSignal.update((prev) => [
    ...prev.filter((item) => `${item.pluginId}:${item.id}` !== key),
    entry,
  ]);
  const disposeDeep = registerDeepSlot({
    kind: "codeBlockRenderer",
    id: contribution.id,
    pluginId: contribution.pluginId,
    payload: Object.freeze({ languages: normalizedLanguages }),
  });
  return () => {
    disposeDeep();
    codeBlockRenderersSignal.update((prev) =>
      prev.filter((item) => `${item.pluginId}:${item.id}` !== key),
    );
  };
}

/** Resolves all matching code block renderers for `language` (case-insensitive), sorted by `order`. */
export function resolvePluginCodeBlockRenderers(
  language: string | undefined,
): readonly PluginCodeBlockRendererContribution[] {
  const normalized = (language ?? "").trim().toLowerCase();
  if (!normalized) return [];
  return [...codeBlockRenderersSignal()]
    .filter((r) => r.languages.includes(normalized))
    .sort((a, b) => (a.order ?? 100) - (b.order ?? 100) || a.pluginId.localeCompare(b.pluginId));
}

/**
 * Invokes matching plugin code block renderers in priority order with fault isolation.
 * Returns `null` when no renderer matches, or when every matching renderer returns
 * `null`/`undefined` or throws — allowing smooth fallback to the default renderer.
 */
export function tryRenderPluginCodeBlock(ctx: {
  code: string;
  language?: string;
  phase: PluginCodeBlockPhase;
  meta?: string;
}): JSX.Element | null {
  const rawLang = (ctx.language ?? "").trim();
  const normalizedLanguage = rawLang.toLowerCase();
  const candidates = resolvePluginCodeBlockRenderers(rawLang);
  if (candidates.length === 0) return null;

  const frozenCtx: PluginCodeBlockRenderContext = Object.freeze({
    code: ctx.code,
    language: rawLang,
    normalizedLanguage,
    phase: ctx.phase,
    meta: ctx.meta,
  });

  for (const renderer of candidates) {
    try {
      const result = renderer.render(frozenCtx);
      if (result !== null && result !== undefined) {
        return result;
      }
    } catch {
      // Faulty code block renderer: try next candidate or fall back cleanly to default.
    }
  }
  return null;
}

/** Returns true if any plugin code block renderer is registered for `language` (case-insensitive). */
export function hasPluginCodeBlockRenderer(language: string | undefined): boolean {
  return resolvePluginCodeBlockRenderers(language).length > 0;
}

/** Returns true if at least one plugin code block renderer is registered. */
export function hasAnyPluginCodeBlockRenderer(): boolean {
  return codeBlockRenderersSignal().length > 0;
}

// ===========================================================================
// Cleanup & Test Reset
// ===========================================================================

/** Unregisters all deep interaction slots owned by `pluginId`. */
export function unregisterPluginDeepSlots(pluginId: string): void {
  batch(() => {
    pluginCommandsSignal.update((prev) => {
      let changed = false;
      const next: Record<string, InternalCommandRecord> = {};
      for (const [k, rec] of Object.entries(prev)) {
        if (rec.contribution.pluginId === pluginId) {
          rec.disposeBus();
          changed = true;
        } else {
          next[k] = rec;
        }
      }
      return changed ? next : prev;
    });
    pluginKeybindingsSignal.update((prev) => prev.filter((item) => item.pluginId !== pluginId));
    slashCommandsSignal.update((prev) => prev.filter((item) => item.pluginId !== pluginId));
    markdownMatchersSignal.update((prev) => prev.filter((item) => item.pluginId !== pluginId));
    workspaceHeaderButtonsSignal.update((prev) => prev.filter((item) => item.pluginId !== pluginId));
    composerHeaderButtonsSignal.update((prev) => prev.filter((item) => item.pluginId !== pluginId));
    composerPillsSignal.update((prev) => prev.filter((item) => item.pluginId !== pluginId));
    composerPillItemsSignal.update((prev) => prev.filter((item) => item.pluginId !== pluginId));
    composerItemsSignal.update((prev) => prev.filter((item) => item.pluginId !== pluginId));
    newWorkspaceItemsSignal.update((prev) => prev.filter((item) => item.pluginId !== pluginId));
    attachmentSourcesSignal.update((prev) => prev.filter((item) => item.pluginId !== pluginId));
    timelineTransformersSignal.update((prev) => prev.filter((item) => item.pluginId !== pluginId));
    timelineRenderersSignal.update((prev) => prev.filter((item) => item.pluginId !== pluginId));
    codeBlockRenderersSignal.update((prev) => prev.filter((item) => item.pluginId !== pluginId));
  });
}

/** Resets every deep interaction slot registry and keybinding override (for isolated tests). */
export function resetPluginDeepSlots(): void {
  batch(() => {
    for (const rec of Object.values(pluginCommandsSignal())) {
      rec.disposeBus();
    }
    pluginCommandsSignal.set({});
    pluginKeybindingsSignal.set([]);
    keybindingOverridesSignal.set({});
    slashCommandsSignal.set([]);
    markdownMatchersSignal.set([]);
    workspaceHeaderButtonsSignal.set([]);
    composerHeaderButtonsSignal.set([]);
    composerPillsSignal.set([]);
    composerPillItemsSignal.set([]);
    composerItemsSignal.set([]);
    newWorkspaceItemsSignal.set([]);
    attachmentSourcesSignal.set([]);
    timelineTransformersSignal.set([]);
    timelineRenderersSignal.set([]);
    codeBlockRenderersSignal.set([]);
  });
}

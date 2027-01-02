import { signal } from "nsh";
import { commandBus, type CommandSource } from "../../actions";
import { registerDeepSlot } from "../slots";
import { PluginSlotError } from "./budget_guards";

const SHORTCUT_RE = /^[a-zA-Z0-9+_.-]+$/;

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

export function unregisterPluginCommandsAndKeybindings(pluginId: string): void {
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
}

export function resetPluginCommandsAndKeybindings(): void {
  for (const rec of Object.values(pluginCommandsSignal())) {
    rec.disposeBus();
  }
  pluginCommandsSignal.set({});
  pluginKeybindingsSignal.set([]);
  keybindingOverridesSignal.set({});
}

import { signal } from "nsh";
import { registerDeepSlot } from "../slots";
import { PluginSlotError } from "./budget_guards";
import type { PluginComposerDraftHandle } from "./draft_workspace_handles";

const SLASH_NAME_RE = /^[a-z][a-z0-9_:-]{0,63}$/;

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

export function unregisterPluginSlashCommands(pluginId: string): void {
  slashCommandsSignal.update((prev) => prev.filter((item) => item.pluginId !== pluginId));
}

export function resetPluginSlashCommands(): void {
  slashCommandsSignal.set([]);
}

import type { SlashCommandSnapshot } from "./draft_options";

export interface DirectorySuggestionEntry {
  readonly path: string;
  readonly kind: "file" | "directory";
}

export interface ClientSlashCommand {
  readonly id: string;
  readonly name: string;
  readonly aliases?: readonly string[];
  readonly description: string;
  readonly insertText: string;
  readonly immediate?: boolean;
}

export interface MergedSlashCommand {
  readonly id: string;
  readonly source: "provider" | "client";
  readonly name: string;
  readonly label: string;
  readonly description: string;
  readonly insertText: string;
  readonly immediate: boolean;
}

export const DEFAULT_CLIENT_COMMANDS: readonly ClientSlashCommand[] = [
  {
    id: "client:clear",
    name: "clear",
    aliases: ["new"],
    description: "Clear the current draft or start a fresh draft agent",
    insertText: "/clear",
    immediate: true,
  },
  {
    id: "client:exit",
    name: "exit",
    aliases: ["quit", "q"],
    description: "Archive the current agent",
    insertText: "/exit",
    immediate: true,
  },
  {
    id: "client:help",
    name: "help",
    description: "Show composer keyboard shortcuts and commands",
    insertText: "/help",
    immediate: true,
  },
];

export type BuiltInClientSlashCommandKind = "clear" | "exit" | "help";

const BUILT_IN_SLASH_BY_NAME: Readonly<Record<string, BuiltInClientSlashCommandKind>> = {
  clear: "clear",
  new: "clear",
  exit: "exit",
  quit: "exit",
  q: "exit",
  help: "help",
};

/**
 * Resolves a built-in client slash command (`/clear`, `/new`, `/exit`, `/quit`, `/q`, `/help`)
 * strictly when there are no attachments and no trailing arguments.
 */
export function resolveBuiltInClientSlashCommand(
  text: string,
  hasAttachments: boolean,
): BuiltInClientSlashCommandKind | null {
  if (hasAttachments) return null;
  const trimmed = text.trim();
  if (!trimmed.startsWith("/")) return null;
  const cmdName = trimmed.slice(1).toLowerCase();
  if (!cmdName || /\s/.test(cmdName)) return null;
  return BUILT_IN_SLASH_BY_NAME[cmdName] ?? null;
}

/**
 * Merges daemon-advertised provider slash commands (e.g. `/mock handled-command`)
 * with client-side commands (e.g. `/clear`, `/exit`) and filters by `query`.
 */
export function mergeSlashCommands(
  providerCommands: readonly SlashCommandSnapshot[],
  clientCommands: readonly ClientSlashCommand[],
  query: string,
): MergedSlashCommand[] {
  const needle = query.trim().toLowerCase().replace(/^\/+/, "");
  const all: MergedSlashCommand[] = [];

  for (const cmd of providerCommands) {
    const insertText = cmd.argumentHint
      ? `/${cmd.name} ${cmd.argumentHint}`
      : `/${cmd.name}`;
    all.push({
      id: `provider:${cmd.name}:${cmd.argumentHint ?? ""}`,
      source: "provider",
      name: cmd.name,
      label: insertText,
      description: cmd.description,
      insertText,
      immediate: false,
    });
  }

  for (const cmd of clientCommands) {
    all.push({
      id: cmd.id,
      source: "client",
      name: cmd.name,
      label: cmd.insertText,
      description: cmd.description,
      insertText: cmd.insertText,
      immediate: Boolean(cmd.immediate),
    });
  }

  if (!needle) return all;
  const aliasesById = new Map<string, readonly string[]>();
  for (const cmd of clientCommands) {
    if (cmd.aliases?.length) aliasesById.set(cmd.id, cmd.aliases);
  }
  return all.filter((item) => {
    const aliasText = (aliasesById.get(item.id) ?? []).join(" ");
    const hay = `${item.name} ${aliasText} ${item.label} ${item.description}`.toLowerCase();
    return hay.includes(needle);
  });
}

function normalizeSuggestionPath(rawPath: string): string {
  return rawPath
    .trim()
    .replace(/\\/g, "/")
    .replace(/^(?:\.\/)+/, "")
    .replace(/^\/+/, "");
}

/**
 * Safely parses `directory_suggestions_response` from `HostApi.directorySuggestions`.
 */
export function parseDirectorySuggestionsResponse(raw: unknown): DirectorySuggestionEntry[] {
  if (!raw || typeof raw !== "object") return [];
  const root = raw as Record<string, unknown>;
  const payload = (root.payload && typeof root.payload === "object"
    ? root.payload
    : root) as Record<string, unknown>;
  const entries = payload.entries;
  if (!Array.isArray(entries)) return [];

  const out: DirectorySuggestionEntry[] = [];
  for (const entry of entries) {
    if (!entry || typeof entry !== "object") continue;
    const obj = entry as Record<string, unknown>;
    if (typeof obj.path !== "string" || !obj.path) continue;
    const path = normalizeSuggestionPath(obj.path);
    if (!path) continue;
    const kind = obj.kind === "directory" ? "directory" : obj.kind === "file" ? "file" : null;
    if (!kind) continue;
    out.push({ path, kind });
  }
  return out;
}

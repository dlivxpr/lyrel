import type { SlashCommandSnapshot } from "./draft_options";

export interface DirectorySuggestionEntry {
  readonly path: string;
  readonly kind: "file" | "directory";
}

export interface ClientSlashCommand {
  readonly id: string;
  readonly name: string;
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
    description: "Clear the current draft and attachment tray",
    insertText: "/clear",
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

/**
 * Merges daemon-advertised provider slash commands (e.g. `/mock handled-command`)
 * with client-side commands (e.g. `/clear`) and filters by `query`.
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
  return all.filter((item) => {
    const hay = `${item.name} ${item.label} ${item.description}`.toLowerCase();
    return hay.includes(needle);
  });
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
    const kind = obj.kind === "directory" ? "directory" : obj.kind === "file" ? "file" : null;
    if (!kind) continue;
    out.push({ path: obj.path, kind });
  }
  return out;
}

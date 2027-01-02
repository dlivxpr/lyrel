import type { ScriptStatusEntryDto } from "lyrel-native";

/** Maximum retained lines per script in the bounded output preview buffer. */
export const MAX_SCRIPT_OUTPUT_LINES = 200;
/** Maximum retained UTF-8 byte length per script in the bounded output preview buffer. */
export const MAX_SCRIPT_OUTPUT_BYTES = 16 * 1024;

/** Bounded per-script output preview snapshot. */
export interface ScriptOutputPreview {
  readonly lines: readonly string[];
  readonly truncated: boolean;
  readonly terminalId: string | null;
}

export const EMPTY_OUTPUT: ScriptOutputPreview = {
  lines: [],
  truncated: false,
  terminalId: null,
};

export function wsKey(workspaceId: string, hostId?: string | null): string {
  const trimmedHost = hostId?.trim();
  return trimmedHost ? `${trimmedHost}::${workspaceId}` : workspaceId;
}

export function itemKey(
  workspaceId: string,
  scriptName: string,
  hostId?: string | null,
): string {
  return `${wsKey(workspaceId, hostId)}##${scriptName}`;
}

export function lookupByWorkspace<T>(
  record: Record<string, T>,
  workspaceId: string,
  hostId?: string | null,
): T | undefined {
  if (hostId && hostId.trim()) {
    return record[wsKey(workspaceId, hostId)];
  }
  if (Object.prototype.hasOwnProperty.call(record, workspaceId)) {
    return record[workspaceId];
  }
  const suffix = `::${workspaceId}`;
  for (const k of Object.keys(record)) {
    if (k.endsWith(suffix)) {
      return record[k];
    }
  }
  return undefined;
}

export function lookupByItem<T>(
  record: Record<string, T>,
  workspaceId: string,
  scriptName: string,
  hostId?: string | null,
): T | undefined {
  if (hostId && hostId.trim()) {
    return record[itemKey(workspaceId, scriptName, hostId)];
  }
  const bare = itemKey(workspaceId, scriptName);
  if (Object.prototype.hasOwnProperty.call(record, bare)) {
    return record[bare];
  }
  const suffix = `::${bare}`;
  for (const k of Object.keys(record)) {
    if (k.endsWith(suffix)) {
      return record[k];
    }
  }
  return undefined;
}

export function lookupEntriesForWorkspace(
  record: Record<string, ScriptStatusEntryDto[]>,
  workspaceId: string,
  hostId?: string | null,
): ScriptStatusEntryDto[] {
  if (hostId && hostId.trim()) {
    return record[wsKey(workspaceId, hostId)] ?? [];
  }
  if (Object.prototype.hasOwnProperty.call(record, workspaceId)) {
    return record[workspaceId];
  }
  const suffix = `::${workspaceId}`;
  const merged: ScriptStatusEntryDto[] = [];
  for (const k of Object.keys(record)) {
    if (k.endsWith(suffix)) {
      merged.push(...record[k]);
    }
  }
  return merged;
}

export function resolveExistingItemKey(
  record: Record<string, ScriptOutputPreview>,
  workspaceId: string,
  scriptName: string,
  hostId?: string | null,
): string {
  if (hostId && hostId.trim()) {
    return itemKey(workspaceId, scriptName, hostId);
  }
  const bare = itemKey(workspaceId, scriptName);
  if (Object.prototype.hasOwnProperty.call(record, bare)) {
    return bare;
  }
  const suffix = `::${bare}`;
  for (const k of Object.keys(record)) {
    if (k.endsWith(suffix)) {
      return k;
    }
  }
  return bare;
}

function approxBytes(lines: readonly string[]): number {
  let total = 0;
  for (const line of lines) {
    total += line.length + 1;
  }
  return total;
}

export function appendBoundedOutput(
  current: ScriptOutputPreview,
  text: string,
  terminalId?: string | null,
): ScriptOutputPreview {
  const incoming = text.split(/\r?\n/).filter((l) => l.length > 0);
  const nextLines = [...current.lines, ...incoming];
  let truncated = current.truncated;

  while (nextLines.length > MAX_SCRIPT_OUTPUT_LINES) {
    nextLines.shift();
    truncated = true;
  }
  while (nextLines.length > 1 && approxBytes(nextLines) > MAX_SCRIPT_OUTPUT_BYTES) {
    nextLines.shift();
    truncated = true;
  }

  return {
    lines: nextLines,
    truncated,
    terminalId: terminalId !== undefined ? terminalId : current.terminalId,
  };
}

export function boundOutputLines(
  text: string,
  remoteTruncated: boolean,
): { lines: string[]; truncated: boolean } {
  if (!text) {
    return { lines: [], truncated: remoteTruncated };
  }
  const split = text.split(/\r?\n/);
  if (split.length > 0 && split[split.length - 1] === "") {
    split.pop();
  }
  let truncated = remoteTruncated;
  while (split.length > MAX_SCRIPT_OUTPUT_LINES) {
    split.shift();
    truncated = true;
  }
  while (split.length > 1 && approxBytes(split) > MAX_SCRIPT_OUTPUT_BYTES) {
    split.shift();
    truncated = true;
  }
  return { lines: split, truncated };
}

import type { FsEntryDto } from "lyrel-native";

export interface QuickOpenApiLike {
  fileExplorerList(cwd: string, path?: string | null): Promise<{ entries: readonly FsEntryDto[] }>;
  directorySuggestions?(
    cwd: string,
    query: string,
    options?: {
      includeFiles?: boolean;
      includeDirectories?: boolean;
      respectGitIgnore?: boolean;
      limit?: number;
    } | null,
  ): Promise<unknown>;
}

export interface SearchQuickOpenOptions {
  readonly api: QuickOpenApiLike;
  readonly cwd: string;
  readonly path?: string;
  readonly query: string;
  readonly recursive: boolean;
  readonly openTabs?: readonly string[];
  readonly mruFiles?: readonly string[];
  readonly limit?: number;
  readonly active?: () => boolean;
}

export function normalizeQuickOpenPath(rawPath: string): string {
  return rawPath
    .trim()
    .replace(/\\/g, "/")
    .replace(/^(?:\.\/)+/, "")
    .replace(/^\/+/, "")
    .replace(/\/+$/, "");
}

function quickOpenBaseName(normPath: string): string {
  const idx = normPath.lastIndexOf("/");
  return idx >= 0 ? normPath.slice(idx + 1) : normPath;
}

function toQuickOpenEntry(
  rawPath: string,
  kind: "file" | "directory",
): FsEntryDto | null {
  const path = normalizeQuickOpenPath(rawPath);
  if (!path) return null;
  return {
    name: quickOpenBaseName(path) || path,
    path,
    kind,
    size: 0,
    modifiedAt: "",
  };
}

export function parseQuickOpenSuggestions(raw: unknown): FsEntryDto[] {
  if (!raw || typeof raw !== "object") return [];
  const root = raw as Record<string, unknown>;
  const payload =
    root.payload && typeof root.payload === "object"
      ? (root.payload as Record<string, unknown>)
      : root;
  const entries = payload.entries;
  if (!Array.isArray(entries)) return [];

  const out: FsEntryDto[] = [];
  for (const item of entries) {
    if (!item || typeof item !== "object") continue;
    const obj = item as Record<string, unknown>;
    if (typeof obj.path !== "string" || !obj.path) continue;
    const kind = obj.kind === "directory" ? "directory" : obj.kind === "file" ? "file" : null;
    if (!kind) continue;
    const entry = toQuickOpenEntry(obj.path, kind);
    if (entry) out.push(entry);
  }
  return out;
}

export function mergeQuickOpenEntries(input: {
  readonly openTabs?: readonly string[];
  readonly mruFiles?: readonly string[];
  readonly entries: readonly FsEntryDto[];
  readonly query: string;
}): FsEntryDto[] {
  const seen = new Set<string>();
  const out: FsEntryDto[] = [];
  const needle = normalizeQuickOpenPath(input.query);

  const pushUnique = (entry: FsEntryDto | null, requireFuzzy: boolean) => {
    if (!entry) return;
    const key = normalizeQuickOpenPath(entry.path);
    if (!key || seen.has(key)) return;
    if (requireFuzzy && needle && fuzzyMatch(key, needle) === null) return;
    seen.add(key);
    out.push(entry.path === key ? entry : { ...entry, path: key });
  };

  for (const tabPath of input.openTabs ?? []) {
    pushUnique(toQuickOpenEntry(tabPath, "file"), true);
  }
  for (const mruPath of input.mruFiles ?? []) {
    pushUnique(toQuickOpenEntry(mruPath, "file"), true);
  }
  for (const entry of input.entries) {
    pushUnique(entry, false);
  }
  return out;
}

async function fallbackWalkFiles(
  api: QuickOpenApiLike,
  cwd: string,
  path: string,
  recursive: boolean,
  active: () => boolean,
): Promise<FsEntryDto[]> {
  const normPath = normalizeQuickOpenPath(path);
  const root = await api.fileExplorerList(cwd, normPath || undefined);
  if (!recursive) return [...root.entries];
  const queue = root.entries.filter((entry) => entry.kind === "directory");
  const found = root.entries.slice(0, 1500);
  for (let cursor = 0; active() && cursor < queue.length && cursor < 24 && found.length < 1500;) {
    const batch = queue.slice(cursor, Math.min(cursor + 4, 24));
    cursor += batch.length;
    const results = await Promise.allSettled(
      batch.map((entry) => api.fileExplorerList(cwd, normalizeQuickOpenPath(entry.path))),
    );
    for (const result of results) {
      if (result.status !== "fulfilled") continue;
      for (const entry of result.value.entries) {
        if (found.length === 1500) break;
        found.push(entry);
        if (entry.kind === "directory" && queue.length < 24) queue.push(entry);
      }
    }
  }
  return found;
}

/**
 * Quick-Open (`Ctrl+P`) file search: queries `HostApi.directorySuggestions` for deep
 * recursive fuzzy lookup (with graceful fallback to `fileExplorerList`) and merges open
 * tabs + MRU files ahead of discovered workspace entries.
 */
export async function searchQuickOpenFiles(options: SearchQuickOpenOptions): Promise<FsEntryDto[]> {
  const active = options.active ?? (() => true);
  const normDir = normalizeQuickOpenPath(options.path ?? "");
  const normQuery = normalizeQuickOpenPath(options.query);
  const searchTerm = normDir && normQuery ? `${normDir}/${normQuery}` : normQuery;

  if (options.recursive && typeof options.api.directorySuggestions === "function") {
    try {
      const raw = await options.api.directorySuggestions(options.cwd, searchTerm, {
        includeFiles: true,
        includeDirectories: true,
        respectGitIgnore: true,
        limit: options.limit ?? 60,
      });
      if (!active()) return [];
      const suggested = parseQuickOpenSuggestions(raw);
      return mergeQuickOpenEntries({
        openTabs: normDir ? [] : options.openTabs,
        mruFiles: normDir ? [] : options.mruFiles,
        entries: suggested,
        query: searchTerm,
      });
    } catch {
      // Fall through to directory listing fallback when backend suggestions fail.
    }
  }

  const listed = await fallbackWalkFiles(
    options.api,
    options.cwd,
    normDir,
    options.recursive,
    active,
  );
  if (!active()) return [];
  return mergeQuickOpenEntries({
    openTabs: normDir ? [] : options.openTabs,
    mruFiles: normDir ? [] : options.mruFiles,
    entries: listed,
    query: normQuery,
  });
}

export function fuzzyMatch(value: string, query: string): readonly number[] | null {
  const needle = query.trim().toLowerCase();
  if (!needle) return [];
  const hay = value.toLowerCase();
  const contiguous = hay.indexOf(needle);
  if (contiguous !== -1) return Array.from({ length: needle.length }, (_, i) => contiguous + i);
  const positions: number[] = [];
  let after = 0;
  for (const char of needle) {
    const index = hay.indexOf(char, after);
    if (index === -1) return null;
    positions.push(index);
    after = index + char.length;
  }
  return positions;
}

export function changeRequestQuery(query: string): { prefix: string; number: number } | null {
  const match = /^([#!])(\d+)$/.exec(query.trim());
  return match ? { prefix: match[1], number: Number(match[2]) } : null;
}

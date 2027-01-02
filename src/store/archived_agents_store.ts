/**
 * Single-owner store for persisted archived **Agent session** summaries per
 * `(hostId, workspaceId)`, including `Storage` hydration (`lyrel.archived_agents.v1`),
 * deduplication, sorting, and daemon RPC synchronization.
 */
import { signal, Storage, untracked } from "nsh";
import { HostRuntime, type HostApi } from "lyrel-native";

/** Maximum archived agents shown in the workspace menu / launcher head. */
export const ARCHIVED_AGENTS_PREVIEW_LIMIT = 5;
/** Maximum archived agents shown on the empty new-tab / draft launcher. */
export const ARCHIVED_AGENTS_LAUNCHER_LIMIT = 3;
export const ARCHIVED_AGENTS_STORAGE_KEY = "lyrel.archived_agents.v1";

export interface ArchivedAgentSummary {
  readonly id: string;
  readonly hostId: string;
  readonly workspaceId: string;
  readonly title: string | null;
  readonly provider: string;
  readonly archivedAt: string;
}

// Per-workspace archived agent cache populated by Storage hydration, daemon RPC discovery, and local archive actions.
const archivedHeadByWorkspace = signal<Record<string, ArchivedAgentSummary[]>>({});
const inFlightFetchByWorkspace = new Map<string, Promise<readonly ArchivedAgentSummary[]>>();
let storageHydrated = false;
let storageHydratePromise: Promise<void> | null = null;

function persistArchivedStore(map: Record<string, ArchivedAgentSummary[]>): void {
  try {
    void Storage.setItem(ARCHIVED_AGENTS_STORAGE_KEY, JSON.stringify(map)).catch(() => {});
  } catch {
    // Ignore storage unavailability in stub environments.
  }
}

export async function hydrateArchivedAgentsFromStorage(): Promise<void> {
  if (storageHydrated) return;
  if (storageHydratePromise) return storageHydratePromise;
  storageHydratePromise = (async () => {
    try {
      const raw = await Storage.getItem(ARCHIVED_AGENTS_STORAGE_KEY);
      if (!raw) {
        storageHydrated = true;
        return;
      }
      const parsed = JSON.parse(raw) as Record<string, ArchivedAgentSummary[]>;
      if (parsed && typeof parsed === "object") {
        archivedHeadByWorkspace.update((current) => {
          const merged: Record<string, ArchivedAgentSummary[]> = { ...parsed };
          for (const [k, items] of Object.entries(current)) {
            const fromDisk = merged[k] ?? [];
            const seen = new Set(items.map((item) => item.id));
            merged[k] = [
              ...items,
              ...fromDisk.filter(
                (item) => item && typeof item.id === "string" && !seen.has(item.id),
              ),
            ].slice(0, 20);
          }
          return merged;
        });
      }
    } catch {
      // Ignore malformed stored cache.
    } finally {
      storageHydrated = true;
    }
  })();
  return storageHydratePromise;
}

function sortArchivedAgents(
  items: readonly ArchivedAgentSummary[],
): ArchivedAgentSummary[] {
  const byId = new Map<string, ArchivedAgentSummary>();
  for (const item of items) {
    if (!item.id) continue;
    const prev = byId.get(item.id);
    if (!prev || Date.parse(item.archivedAt) >= Date.parse(prev.archivedAt)) {
      byId.set(item.id, item);
    }
  }
  return [...byId.values()]
    .sort((a, b) => (Date.parse(b.archivedAt) || 0) - (Date.parse(a.archivedAt) || 0))
    .slice(0, 20);
}

/** Parses daemon `agent.archive.sync`, `fetch_agent_history`, or `fetch_agents` payloads into summaries. */
export function parseArchivedAgentsResponse(
  raw: unknown,
  hostId: string,
  workspaceId: string,
): ArchivedAgentSummary[] {
  const payload =
    raw && typeof raw === "object" && "payload" in raw
      ? (raw as { payload?: unknown }).payload
      : raw;
  if (!payload || typeof payload !== "object") return [];
  const obj = payload as Record<string, unknown>;
  const snapshot =
    obj.snapshot && typeof obj.snapshot === "object"
      ? (obj.snapshot as Record<string, unknown>)
      : null;
  const delta =
    obj.delta && typeof obj.delta === "object"
      ? (obj.delta as Record<string, unknown>)
      : null;
  const rows = Array.isArray(snapshot?.items)
    ? snapshot.items
    : Array.isArray(delta?.upserts)
      ? delta.upserts
      : Array.isArray(obj.entries)
        ? obj.entries
        : Array.isArray(obj.agents)
          ? obj.agents
          : Array.isArray(obj.records)
            ? obj.records
            : Array.isArray(obj.items)
              ? obj.items
              : [];
  const out: ArchivedAgentSummary[] = [];
  for (const row of rows) {
    if (!row || typeof row !== "object") continue;
    const r = row as Record<string, unknown>;
    const candidate =
      r.agent && typeof r.agent === "object"
        ? (r.agent as Record<string, unknown>)
        : r.item && typeof r.item === "object"
          ? (r.item as Record<string, unknown>)
          : r.value && typeof r.value === "object"
            ? (r.value as Record<string, unknown>)
            : r;
    const id = typeof candidate.id === "string" ? candidate.id.trim() : "";
    const wsId = typeof candidate.workspaceId === "string" ? candidate.workspaceId : "";
    const archivedAt =
      typeof candidate.archivedAt === "string" && candidate.archivedAt.length > 0
        ? candidate.archivedAt
        : null;
    if (!id || !archivedAt) continue;
    if (workspaceId && wsId && wsId !== workspaceId) continue;
    if (
      candidate.internal === true ||
      candidate.background === true ||
      (typeof candidate.parentAgentId === "string" &&
        candidate.parentAgentId.trim().length > 0)
    ) {
      continue;
    }
    out.push({
      id,
      hostId,
      workspaceId: wsId || workspaceId,
      title:
        typeof candidate.title === "string" && candidate.title.trim().length > 0
          ? candidate.title
          : null,
      provider: typeof candidate.provider === "string" ? candidate.provider : "pi",
      archivedAt,
    });
  }
  return sortArchivedAgents(out);
}

export function mergeArchivedAgentsForWorkspace(
  hostId: string,
  workspaceId: string,
  discovered: readonly ArchivedAgentSummary[],
): void {
  if (discovered.length === 0) return;
  const key = `${hostId}:${workspaceId}`;
  archivedHeadByWorkspace.update((prev) => {
    const merged = sortArchivedAgents([...discovered, ...(prev[key] ?? [])]);
    const next = { ...prev, [key]: merged };
    persistArchivedStore(next);
    return next;
  });
}

export function recordArchivedAgent(agent: ArchivedAgentSummary): void {
  const key = `${agent.hostId}:${agent.workspaceId}`;
  archivedHeadByWorkspace.update((prev) => {
    const existing = prev[key] ?? [];
    const deduped = sortArchivedAgents([
      agent,
      ...existing.filter((item) => item.id !== agent.id),
    ]);
    const next = {
      ...prev,
      [key]: deduped,
    };
    persistArchivedStore(next);
    return next;
  });
}

export function removeArchivedAgentRecord(
  hostId: string,
  workspaceId: string,
  agentId: string,
): void {
  const key = `${hostId}:${workspaceId}`;
  archivedHeadByWorkspace.update((prev) => {
    const existing = prev[key];
    if (!existing) return prev;
    const next = {
      ...prev,
      [key]: existing.filter((item) => item.id !== agentId),
    };
    persistArchivedStore(next);
    return next;
  });
}

export function archivedAgentsForWorkspace(
  hostId: string,
  workspaceId: string,
): readonly ArchivedAgentSummary[] {
  return archivedHeadByWorkspace()[`${hostId}:${workspaceId}`] ?? [];
}

/**
 * Fetches persisted archived agents from the daemon (`fetch_agent_history_request`,
 * `agent.archive.sync.request`, and `listAgents` archived records) and merges them
 * with cached/stored entries for `(hostId, workspaceId)`.
 */
export async function refreshArchivedAgents(
  hostId: string,
  workspaceId: string,
): Promise<readonly ArchivedAgentSummary[]> {
  if (!hostId || !workspaceId) return [];
  const key = `${hostId}:${workspaceId}`;
  const existingFlight = inFlightFetchByWorkspace.get(key);
  if (existingFlight) return existingFlight;

  const flight = (async () => {
    await hydrateArchivedAgentsFromStorage();
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(hostId);
      const collected: ArchivedAgentSummary[] = [];
      const [historyRes, syncRes, listRes] = await Promise.allSettled([
        api.rawRpc(
          {
            type: "fetch_agent_history_request",
            filter: { workspaceId, archivedOnly: true, excludeSubagents: true },
            sort: [{ key: "archived_at", direction: "desc" }],
            page: { limit: 20 },
          },
          true,
          6_000,
        ),
        api.rawRpc(
          { type: "agent.archive.sync.request", args: { workspaceId } },
          true,
          6_000,
        ),
        api.listAgents(false, false),
      ]);
      for (const result of [historyRes, syncRes, listRes]) {
        if (result.status === "fulfilled") {
          collected.push(...parseArchivedAgentsResponse(result.value, hostId, workspaceId));
        }
      }
      if (listRes.status === "fulfilled") {
        // Active (unarchived) agents returned by listAgents must be pruned from the local archived cache.
        const rawVal = listRes.value;
        const payload =
          rawVal && typeof rawVal === "object" && "payload" in rawVal
            ? (rawVal as { payload?: unknown }).payload
            : rawVal;
        const obj =
          payload && typeof payload === "object"
            ? (payload as Record<string, unknown>)
            : null;
        const activeRows = Array.isArray(obj?.entries)
          ? obj.entries
          : Array.isArray(obj?.agents)
            ? obj.agents
            : [];
        for (const row of activeRows) {
          if (!row || typeof row !== "object") continue;
          const r = row as Record<string, unknown>;
          const activeId = typeof r.id === "string" ? r.id.trim() : "";
          const archived = typeof r.archivedAt === "string" && r.archivedAt.length > 0;
          if (activeId && !archived) {
            removeArchivedAgentRecord(hostId, workspaceId, activeId);
          }
        }
      }
      if (collected.length > 0) {
        mergeArchivedAgentsForWorkspace(hostId, workspaceId, collected);
      }
    } catch {
      // Host disconnected or unavailable; keep hydrated/cached entries.
    } finally {
      api?.dispose();
      inFlightFetchByWorkspace.delete(key);
    }
    return untracked(() => archivedAgentsForWorkspace(hostId, workspaceId));
  })();

  inFlightFetchByWorkspace.set(key, flight);
  return flight;
}

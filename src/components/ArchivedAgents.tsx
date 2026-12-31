import { cleanup, effect, signal, Storage, Text, untracked, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { HostRuntime, type HostApi } from "lyrel-native";
import { COMMAND_IDS, commandBus } from "../actions";
import {
  Button,
  Icon,
  MenuItem,
  MenuSeparator,
  ProviderIcon,
  Spinner,
  Submenu,
  Surface,
} from "../ui";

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
              ...fromDisk.filter((item) => item && typeof item.id === "string" && !seen.has(item.id)),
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

function sortArchivedAgents(items: readonly ArchivedAgentSummary[]): ArchivedAgentSummary[] {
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
      (typeof candidate.parentAgentId === "string" && candidate.parentAgentId.trim().length > 0)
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
    const deduped = sortArchivedAgents([agent, ...existing.filter((item) => item.id !== agent.id)]);
    const next = {
      ...prev,
      [key]: deduped,
    };
    persistArchivedStore(next);
    return next;
  });
}

export function removeArchivedAgentRecord(hostId: string, workspaceId: string, agentId: string): void {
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
        api.rawRpc({ type: "agent.archive.sync.request", args: { workspaceId } }, true, 6_000),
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
        const obj = payload && typeof payload === "object" ? (payload as Record<string, unknown>) : null;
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

/** Formats a compact relative timestamp (e.g. `2m`, `3h`, `1d`) matching Paseo's `formatCompactTimeAgo`. */
export function formatCompactArchiveAge(isoDate: string): string {
  const parsed = Date.parse(isoDate);
  if (!Number.isFinite(parsed)) return "";
  const diffMs = Math.max(0, Date.now() - parsed);
  const mins = Math.floor(diffMs / 60_000);
  if (mins < 1) return t("shortcutsV23.justNow");
  if (mins < 60) return `${mins}m`;
  const hours = Math.floor(mins / 60);
  if (hours < 24) return `${hours}h`;
  const days = Math.floor(hours / 24);
  return `${days}d`;
}

/** Opens Command Center on the Archived tab (`archived-agents/internal/menu.tsx`). */
export function showAllArchivedAgents(): void {
  void commandBus.execute(COMMAND_IDS.commandCenterOpen, "button", { tab: "archived" });
}

export interface ArchivedAgentsSubmenuProps {
  hostId: string;
  workspaceId: string;
  onSelectAgent: (agent: ArchivedAgentSummary) => void;
}

/**
 * Paseo-aligned `Archived agents` cascading submenu (`archived-agents/internal/menu.tsx`)
 * for the Workspace header `···` menu and `+` new-tab menu.
 */
export function ArchivedAgentsSubmenu(props: ArchivedAgentsSubmenuProps): JSX.Element {
  effect(() => {
    const hostId = props.hostId;
    const workspaceId = props.workspaceId;
    let active = true;
    queueMicrotask(() => {
      if (active) void refreshArchivedAgents(hostId, workspaceId);
    });
    return () => {
      active = false;
    };
  });

  return (
    <Submenu
      testID="workspace-header-archived-agents"
      backLabel={t("common.back")}
      trigger={
        <View class="flex-row items-center gap-2 px-2 py-1.5 hover:bg-accent rounded-sm">
          <Icon name="archive-restore" size="sm" tone="muted-foreground" />
          <Text class="flex-1 text-sm text-popover-foreground">
            {t("archivedAgents.title")}
          </Text>
          <Icon name="chevron-right" size="sm" tone="muted-foreground" />
        </View>
      }
    >
      {() => {
        const list = archivedAgentsForWorkspace(props.hostId, props.workspaceId).slice(
          0,
          ARCHIVED_AGENTS_PREVIEW_LIMIT,
        );
        if (list.length === 0) {
          return (
            <MenuItem testID="archived-agents-menu-empty" disabled>
              {t("archivedAgents.empty")}
            </MenuItem>
          );
        }
        return (
          <>
            {list.map((agent) => (
              <MenuItem
                testID={`archived-agents-menu-agent-${agent.id}`}
                onSelect={() => props.onSelectAgent(agent)}
              >
                <View class="min-w-0 flex-1 flex-row items-center justify-between gap-2">
                  <View class="min-w-0 flex-1 flex-row items-center gap-2">
                    <ProviderIcon provider={agent.provider} size="sm" />
                    <Text class="min-w-0 flex-1 truncate text-sm text-popover-foreground">
                      {agent.title || t("agentList.fallbackTitle")}
                    </Text>
                  </View>
                  <Text class="shrink-0 text-xs text-muted-foreground tabular-nums">
                    {formatCompactArchiveAge(agent.archivedAt)}
                  </Text>
                </View>
              </MenuItem>
            ))}
            <MenuSeparator />
            <MenuItem
              testID="archived-agents-menu-show-all"
              onSelect={() => showAllArchivedAgents()}
            >
              {t("archivedAgents.showAll")}
            </MenuItem>
          </>
        );
      }}
    </Submenu>
  );
}

export interface ArchivedAgentsLauncherListProps {
  hostId: string;
  workspaceId: string;
  onSelectAgent: (agent: ArchivedAgentSummary) => void;
}

/**
 * Compact list of up to 3 recent archived agents shown on an empty new-tab / draft launcher
 * (`archived-agents/internal/launcher.ts`), warming/reopening read-only tabs cleanly.
 */
export function ArchivedAgentsLauncherList(props: ArchivedAgentsLauncherListProps): JSX.Element {
  effect(() => {
    const hostId = props.hostId;
    const workspaceId = props.workspaceId;
    let active = true;
    queueMicrotask(() => {
      if (active) void refreshArchivedAgents(hostId, workspaceId);
    });
    return () => {
      active = false;
    };
  });

  return (
    <>
      {() => {
        const list = archivedAgentsForWorkspace(props.hostId, props.workspaceId);
        const visible = list.slice(0, ARCHIVED_AGENTS_LAUNCHER_LIMIT);
        if (visible.length === 0) return null;
        return (
          <View testID="archived-agents-launcher" class="w-full max-w-md gap-1 pt-2">
            <View class="flex-row items-center justify-between px-1">
              <Text class="text-xs font-medium text-muted-foreground">
                {t("archivedAgents.title")}
              </Text>
              {list.length > ARCHIVED_AGENTS_LAUNCHER_LIMIT ? (
                <Button
                  testID="archived-agents-launcher-show-all"
                  variant="ghost"
                  size="sm"
                  class="h-6 px-1.5 text-xs text-muted-foreground"
                  onPress={() => showAllArchivedAgents()}
                >
                  {t("archivedAgents.showAll")}
                </Button>
              ) : null}
            </View>
            <View class="gap-1">
              {visible.map((agent) => (
                <Button
                  testID={`archived-agents-launcher-${agent.id}`}
                  variant="ghost"
                  size="sm"
                  class="h-8 w-full justify-between rounded-md px-2.5 hover:bg-surface-hover"
                  onPress={() => props.onSelectAgent(agent)}
                >
                  <View class="min-w-0 flex-1 flex-row items-center justify-between gap-2">
                    <View class="min-w-0 flex-1 flex-row items-center gap-2">
                      <ProviderIcon provider={agent.provider} size="sm" />
                      <Text class="min-w-0 flex-1 truncate text-xs text-foreground">
                        {agent.title || t("agentList.fallbackTitle")}
                      </Text>
                    </View>
                    <Text class="shrink-0 text-xs text-muted-foreground tabular-nums">
                      {formatCompactArchiveAge(agent.archivedAt)}
                    </Text>
                  </View>
                </Button>
              ))}
            </View>
          </View>
        );
      }}
    </>
  );
}

export interface ArchivedAgentCalloutProps {
  hostId: string;
  agentId: string;
  workspaceId?: string;
  /** True while the owning workspace archive-undo is restoring this agent. */
  isWorkspaceRestoring?: boolean;
  /** Called immediately after unarchive succeeds so the host pane can re-enable Composer. */
  onUnarchived?: () => void;
}

/**
 * Paseo-aligned `ArchivedAgentCallout` (`components/archived-agent-callout.tsx`):
 * sits in the Composer's rail when viewing an archived agent, offering `"Unarchive"`
 * (`agent.unarchive.request`) with spinner state and inline error handling.
 */
export function ArchivedAgentCallout(props: ArchivedAgentCalloutProps): JSX.Element {
  const unarchiving = signal(false);
  const errorMessage = signal<string | null>(null);
  let mounted = true;
  let lastTargetKey = `${props.hostId}:${props.agentId}`;

  cleanup(() => {
    mounted = false;
  });

  effect(() => {
    const key = `${props.hostId}:${props.agentId}`;
    if (key !== lastTargetKey) {
      lastTargetKey = key;
      queueMicrotask(() => {
        if (!mounted) return;
        unarchiving.set(false);
        errorMessage.set(null);
      });
    }
  });

  const handleUnarchive = async () => {
    if (unarchiving() || props.isWorkspaceRestoring) return;
    const attemptKey = `${props.hostId}:${props.agentId}`;
    unarchiving.set(true);
    errorMessage.set(null);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(props.hostId);
      await api.rawRpc(
        { type: "agent.unarchive.request", agentId: props.agentId },
        false,
        10_000,
      );
      if (props.workspaceId) {
        removeArchivedAgentRecord(props.hostId, props.workspaceId, props.agentId);
      }
      if (mounted && lastTargetKey === attemptKey) {
        props.onUnarchived?.();
      }
    } catch (err) {
      if (mounted && lastTargetKey === attemptKey) {
        errorMessage.set(err instanceof Error ? err.message : String(err));
      }
    } finally {
      api?.dispose();
      if (mounted && lastTargetKey === attemptKey) {
        unarchiving.set(false);
      }
    }
  };

  const showingUnarchiving = () => Boolean(props.isWorkspaceRestoring) || unarchiving();

  return (
    <View class="w-full items-center px-4 pb-4" style={{ minHeight: 75 }}>
      <View class="w-full max-w-[820px] gap-2">
        <Surface
          testID={showingUnarchiving() ? "agent-unarchiving-callout" : "agent-archived-callout"}
          variant="card"
          class="rounded-2xl border border-border bg-surface-1 px-6 py-4"
        >
          <View class="min-h-8 flex-row items-center justify-center gap-3">
            {() =>
              showingUnarchiving() ? (
                <>
                  <Spinner size="sm" />
                  <Text class="text-sm text-muted-foreground">
                    {t("agentPanel.archived.unarchiving")}
                  </Text>
                </>
              ) : (
                <>
                  <Text class="shrink text-sm text-muted-foreground">
                    {t("agentPanel.archived.callout")}
                  </Text>
                  <Button
                    testID="agent-archived-unarchive-btn"
                    variant="secondary"
                    size="sm"
                    onPress={() => void handleUnarchive()}
                  >
                    <View class="flex-row items-center gap-1.5">
                      <Icon name="archive-restore" size="sm" tone="foreground" />
                      <Text class="text-xs font-medium text-foreground">
                        {t("agentPanel.archived.unarchive")}
                      </Text>
                    </View>
                  </Button>
                </>
              )
            }
          </View>
        </Surface>
        {() => {
          const err = errorMessage();
          if (showingUnarchiving() || !err) return null;
          return (
            <Text testID="agent-unarchive-error" class="text-center text-xs text-status-danger">
              {err}
            </Text>
          );
        }}
      </View>
    </View>
  );
}

/**
 * Host-synced dynamic client plugin lifecycle controller (`PluginHostSync`).
 *
 * Watches connected hosts (`hostsMirror()`), fetches `listPlugins()` +
 * `getPluginCatalog()`, dynamically activates enabled plugins via the zero-`eval`
 * `client_loader.ts`, atomically reloads changed versions/bundles/contributions
 * without leaking RPC subscriptions or slots, and cleanly deactivates disabled or
 * removed plugins so zero UI residue remains.
 */
import { effect, signal } from "nsh";
import {
  HostRuntime,
  type PluginCatalogGetResultDto,
  type PluginListResultDto,
} from "lyrel-native";
import { hostsMirror } from "../store/workspace_catalog_store";
import {
  createHostPluginRpcClient,
  loadDeclarativeClientPlugin,
  type ClientContributionRpcClient,
  type PluginBundleCacheLike,
} from "./declarative/index";
import { deactivatePlugin, type ManagedExtensionStatus } from "./extensions_runtime";
import { setPluginHosts, type PluginHostOption } from "./slots";

export interface PluginPanelOpenRequest {
  readonly seq: number;
  readonly pluginId: string;
  readonly panelId: string;
  readonly params?: Record<string, unknown>;
}

export interface SyncHostDescriptor {
  readonly hostId: string;
  readonly label: string;
  readonly connected: boolean;
}

export interface SyncHostApi {
  listPlugins(): Promise<PluginListResultDto>;
  getPluginCatalog(includeCachedBundles?: boolean | null): Promise<PluginCatalogGetResultDto>;
  dispose?(): void;
}

export interface PluginHostSyncOptions {
  /** Optional host list accessor (defaults to `hostsMirror()`). */
  readonly getHosts?: () => readonly SyncHostDescriptor[];
  /** Optional host API factory (defaults to `HostRuntime.getApi(hostId)`). */
  readonly getHostApi?: (hostId: string) => SyncHostApi;
  /** Optional RPC client factory for declarative plugin contributions. */
  readonly createRpcClient?: (hostId: string, pluginId: string) => ClientContributionRpcClient;
  /** Optional runtime event subscriber (defaults to `HostRuntime.onEvent`). */
  readonly subscribeRuntimeEvents?: (
    listener: (event: { kind: string; hostId?: string | null }) => void,
  ) => (() => void) | Promise<() => void>;
  /** Optional `PluginBundleCache` override for tests. */
  readonly bundleCache?: PluginBundleCacheLike;
  /** Optional Screen navigation handler. */
  readonly onOpenScreen?: (pluginId: string, screenId: string, params?: Record<string, string>) => void;
  /** Optional Panel open handler. */
  readonly onOpenPanel?: (pluginId: string, panelId: string, params?: Record<string, unknown>) => void;
  /** Optional redacted error logger. */
  readonly onErrorLog?: (pluginId: string, message: string) => void;
}

interface HostPluginEntrySnapshot {
  readonly pluginId: string;
  readonly version: string;
  readonly fingerprint: string;
  readonly sha256: string | null;
  readonly clientContributionsJson: string | null;
  readonly apiVersion: string | null;
}

interface LoadedPluginRecord {
  readonly pluginId: string;
  readonly primaryHostId: string;
  readonly fingerprint: string;
  readonly status: ManagedExtensionStatus;
}

export interface HostPluginSyncSnapshot {
  readonly hostId: string;
  readonly pluginsEnabled: boolean;
  readonly activePluginIds: readonly string[];
  readonly lastError: string | null;
}

interface HostState {
  hostLabel: string;
  connected: boolean;
  seq: number;
  pluginsEnabled: boolean;
  activePlugins: Map<string, HostPluginEntrySnapshot>;
  lastError: string | null;
  inFlight: Promise<void> | null;
}

interface ActiveSyncController {
  refresh(hostId?: string): Promise<void>;
  stop(): void;
  snapshot(): Readonly<Record<string, HostPluginSyncSnapshot>>;
  loadedPlugins(): ReadonlyMap<string, LoadedPluginRecord>;
}

const syncSnapshotSignal = signal<Record<string, HostPluginSyncSnapshot>>({});
const pendingPanelOpenSignal = signal<PluginPanelOpenRequest | null>(null);
let nextPanelOpenSeq = 1;
let activeController: ActiveSyncController | null = null;
let activeStopFn: (() => void) | null = null;

/** Queues a panel-open request from a declarative plugin contribution (consumed by `WorkspaceScreen`). */
export function requestOpenPluginPanel(
  pluginId: string,
  panelId: string,
  params?: Record<string, unknown>,
): void {
  const cleanPlugin = pluginId.trim();
  const cleanPanel = panelId.trim();
  if (!cleanPlugin || !cleanPanel) return;
  const seq = nextPanelOpenSeq++;
  pendingPanelOpenSignal.set(
    Object.freeze({
      seq,
      pluginId: cleanPlugin,
      panelId: cleanPanel,
      params: params ? { ...params } : undefined,
    }),
  );
}

/** Returns the pending declarative plugin panel-open request, if any. */
export function pendingPluginPanelOpenRequest(): PluginPanelOpenRequest | null {
  return pendingPanelOpenSignal();
}

/** Clears a handled declarative plugin panel-open request matching `seq`. */
export function clearPluginPanelOpenRequest(seq: number): void {
  const cur = pendingPanelOpenSignal();
  if (cur && cur.seq === seq) {
    pendingPanelOpenSignal.set(null);
  }
}

function computePluginFingerprint(input: {
  version: string;
  sha256: string | null;
  apiVersion: string | null;
  clientContributionsJson: string | null;
}): string {
  return `${input.version}|${input.sha256 ?? ""}|${input.apiVersion ?? ""}|${input.clientContributionsJson ?? ""}`;
}

function defaultGetHosts(): readonly SyncHostDescriptor[] {
  return hostsMirror().map((h) => ({
    hostId: h.hostId,
    label: h.label,
    connected: h.state === "connected",
  }));
}

function createController(options?: PluginHostSyncOptions): ActiveSyncController {
  let stopped = false;
  const hostStates = new Map<string, HostState>();
  const loadedPlugins = new Map<string, LoadedPluginRecord>();

  const getHosts = options?.getHosts ?? defaultGetHosts;
  const getHostApi = options?.getHostApi ?? ((hostId: string) => HostRuntime.getApi(hostId));
  const createRpc =
    options?.createRpcClient ??
    ((hostId: string, pluginId: string) => createHostPluginRpcClient(hostId, pluginId));

  const publishSnapshot = () => {
    const out: Record<string, HostPluginSyncSnapshot> = {};
    for (const [hostId, st] of hostStates.entries()) {
      out[hostId] = Object.freeze({
        hostId,
        pluginsEnabled: st.pluginsEnabled,
        activePluginIds: Object.freeze([...st.activePlugins.keys()].sort()),
        lastError: st.lastError,
      });
    }
    syncSnapshotSignal.set(out);
  };

  const reconcileAllPlugins = () => {
    if (stopped) return;

    // Collect all connected hosts that have each plugin enabled.
    const ownersByPlugin = new Map<
      string,
      Array<{ hostId: string; label: string; connected: boolean; entry: HostPluginEntrySnapshot }>
    >();

    for (const [hostId, st] of hostStates.entries()) {
      if (!st.connected || !st.pluginsEnabled) continue;
      for (const [pluginId, entry] of st.activePlugins.entries()) {
        const list = ownersByPlugin.get(pluginId) ?? [];
        list.push({
          hostId,
          label: st.hostLabel,
          connected: st.connected,
          entry,
        });
        ownersByPlugin.set(pluginId, list);
      }
    }

    // 1. Deactivate plugins no longer active on any connected host.
    for (const pluginId of [...loadedPlugins.keys()]) {
      if (!ownersByPlugin.has(pluginId)) {
        loadedPlugins.delete(pluginId);
        setPluginHosts(pluginId, []);
        deactivatePlugin(pluginId);
      }
    }

    // 2. Load or atomically reload active plugins whose fingerprint or primary host changed.
    for (const [pluginId, owners] of ownersByPlugin.entries()) {
      const hostOptions: PluginHostOption[] = owners.map((o) => ({
        hostId: o.hostId,
        label: o.label,
        connected: o.connected,
      }));
      setPluginHosts(pluginId, hostOptions);

      const primary = owners[0];
      const existing = loadedPlugins.get(pluginId);
      if (
        existing &&
        existing.primaryHostId === primary.hostId &&
        existing.fingerprint === primary.entry.fingerprint
      ) {
        continue;
      }

      const rpcClient = createRpc(primary.hostId, pluginId);
      const result = loadDeclarativeClientPlugin({
        pluginId,
        version: primary.entry.version,
        apiVersion: primary.entry.apiVersion,
        clientContributionsJson: primary.entry.clientContributionsJson,
        expectedSha256: primary.entry.sha256,
        rpc: rpcClient,
        bundleCache: options?.bundleCache,
        onOpenScreen: options?.onOpenScreen
          ? (screenId, params) => options.onOpenScreen!(pluginId, screenId, params)
          : undefined,
        onOpenPanel: options?.onOpenPanel
          ? (panelId, params) => options.onOpenPanel!(pluginId, panelId, params)
          : undefined,
        onErrorLog: options?.onErrorLog,
      });

      loadedPlugins.set(pluginId, {
        pluginId,
        primaryHostId: primary.hostId,
        fingerprint: primary.entry.fingerprint,
        status: result.status,
      });
    }

    publishSnapshot();
  };

  const syncSingleHost = async (host: SyncHostDescriptor): Promise<void> => {
    if (stopped) return;
    let st = hostStates.get(host.hostId);
    if (!st) {
      st = {
        hostLabel: host.label,
        connected: host.connected,
        seq: 0,
        pluginsEnabled: false,
        activePlugins: new Map(),
        lastError: null,
        inFlight: null,
      };
      hostStates.set(host.hostId, st);
    } else {
      st.hostLabel = host.label;
      st.connected = host.connected;
    }

    if (!host.connected) {
      st.seq += 1;
      st.activePlugins.clear();
      reconcileAllPlugins();
      return;
    }

    const seq = ++st.seq;
    let api: SyncHostApi;
    try {
      api = getHostApi(host.hostId);
    } catch (err) {
      st.lastError = err instanceof Error ? err.message : String(err);
      publishSnapshot();
      return;
    }

    let run: Promise<void> | null = null;
    run = (async () => {
      try {
        const [listRes, catalogRes] = await Promise.all([
          api.listPlugins(),
          api.getPluginCatalog(true),
        ]);
        if (stopped || seq !== st.seq) return;

        if (listRes.error || catalogRes.error) {
          st.lastError = listRes.error ?? catalogRes.error ?? "catalog_sync_error";
          publishSnapshot();
          return;
        }

        const pluginsEnabled = listRes.pluginsEnabled !== false;
        st.pluginsEnabled = pluginsEnabled;
        st.lastError = null;
        st.activePlugins.clear();

        if (pluginsEnabled) {
          const summaryById = new Map(listRes.plugins.map((p) => [p.id, p]));
          for (const cat of catalogRes.plugins) {
            const summary = summaryById.get(cat.id);
            const isEnabled = summary ? summary.enabled : cat.enabled;
            const state = (summary?.state ?? cat.state).toLowerCase();
            if (!isEnabled || state === "disabled" || state === "stopping") {
              continue;
            }
            const hasClientPayload = Boolean(
              cat.clientContributionsJson ||
                (cat.clientBundle?.sha256 && cat.clientBundle.cached === true),
            );
            if (!hasClientPayload) {
              continue;
            }
            const version = cat.version ?? summary?.version ?? "0.0.0";
            const sha256 = cat.clientBundle?.sha256 ?? null;
            const apiVersion = cat.clientBundle?.apiVersion ?? null;
            const clientContributionsJson = cat.clientContributionsJson ?? null;
            st.activePlugins.set(cat.id, {
              pluginId: cat.id,
              version,
              sha256,
              apiVersion,
              clientContributionsJson,
              fingerprint: computePluginFingerprint({
                version,
                sha256,
                apiVersion,
                clientContributionsJson,
              }),
            });
          }
        }

        reconcileAllPlugins();
      } catch (err) {
        if (!stopped && seq === st.seq) {
          st.lastError = err instanceof Error ? err.message : String(err);
          publishSnapshot();
        }
      } finally {
        try {
          api.dispose?.();
        } catch {
          // Ignore dispose failure.
        }
        if (run && st.inFlight === run) {
          st.inFlight = null;
        }
      }
    })();

    st.inFlight = run;
    await run;
  };

  const refresh = async (targetHostId?: string): Promise<void> => {
    if (stopped) return;
    const hosts = getHosts();
    const currentIds = new Set(hosts.map((h) => h.hostId));

    // Prune hosts no longer present.
    let removedAny = false;
    for (const hostId of [...hostStates.keys()]) {
      if (!currentIds.has(hostId)) {
        const prev = hostStates.get(hostId);
        if (prev) prev.seq += 1;
        hostStates.delete(hostId);
        removedAny = true;
      }
    }
    if (removedAny) {
      reconcileAllPlugins();
    }

    const targets = targetHostId
      ? hosts.filter((h) => h.hostId === targetHostId)
      : hosts;

    await Promise.all(targets.map((h) => syncSingleHost(h)));
  };

  // Watch reactive hosts list (bound to active owner if present, gated by `stopped`).
  let lastHostSig = "";
  effect(() => {
    if (stopped) return;
    const hosts = getHosts();
    const sig = hosts.map((h) => `${h.hostId}:${h.label}:${h.connected ? 1 : 0}`).join("|");
    if (sig === lastHostSig) return;
    lastHostSig = sig;
    queueMicrotask(() => {
      if (!stopped) void refresh();
    });
  });

  // Subscribe to runtime connect/disconnect events when HostRuntime is active.
  const runtimeUnsub: { fn: (() => void) | null } = { fn: null };
  const subscribeEvents =
    options?.subscribeRuntimeEvents ??
    ((listener) => {
      try {
        return HostRuntime.onEvent((evt) => listener(evt));
      } catch {
        return () => {};
      }
    });
  Promise.resolve(
    subscribeEvents((evt) => {
      if (stopped) return;
      if (
        evt.kind === "connected" ||
        evt.kind === "disconnected" ||
        evt.kind === "hostRemoved" ||
        evt.kind === "subscriptionsRestored"
      ) {
        void refresh(evt.hostId ?? undefined);
      }
    }),
  )
    .then((unsub) => {
      if (stopped) {
        try {
          unsub();
        } catch {
          // Ignore cleanup errors.
        }
      } else {
        runtimeUnsub.fn = unsub;
      }
    })
    .catch(() => {});

  const stop = () => {
    if (stopped) return;
    stopped = true;
    try {
      runtimeUnsub.fn?.();
    } catch {
      // Ignore cleanup errors.
    }
    for (const pluginId of [...loadedPlugins.keys()]) {
      setPluginHosts(pluginId, []);
      deactivatePlugin(pluginId);
    }
    loadedPlugins.clear();
    hostStates.clear();
    syncSnapshotSignal.set({});
  };

  return {
    refresh,
    stop,
    snapshot: () => syncSnapshotSignal(),
    loadedPlugins: () => loadedPlugins,
  };
}

/** Starts the singleton `PluginHostSync` controller (idempotent). */
export function startPluginHostSync(options?: PluginHostSyncOptions): () => void {
  if (activeStopFn) return activeStopFn;
  const controller = createController(options);
  activeController = controller;
  activeStopFn = () => {
    if (activeController === controller) {
      activeController = null;
      activeStopFn = null;
    }
    controller.stop();
  };
  return activeStopFn;
}

/** Triggers an immediate catalog sync for `hostId` (or all connected hosts). */
export async function refreshPluginHostSync(hostId?: string): Promise<void> {
  if (!activeController) return;
  await activeController.refresh(hostId);
}

/** Stops the active `PluginHostSync` controller and cleans up all dynamically loaded plugins. */
export function stopPluginHostSync(): void {
  activeStopFn?.();
}

/** Returns a reactive snapshot of per-host synced plugin state. */
export function getPluginHostSyncState(): Readonly<Record<string, HostPluginSyncSnapshot>> {
  return syncSnapshotSignal();
}

/** Resets host sync state (for isolated unit/integration tests). */
export function resetPluginHostSync(): void {
  stopPluginHostSync();
  syncSnapshotSignal.set({});
  pendingPanelOpenSignal.set(null);
}

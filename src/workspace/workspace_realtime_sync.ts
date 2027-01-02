import { batch, effect, lifecycle, platform, untracked } from "nsh";
import { t } from "nsh/i18n";
import { HostRuntime, type HostApi, type TerminalProfileDto } from "lyrel-native";
import { commandBus } from "../actions";
import { draftStore } from "../composer";
import type { RichComposerHandle } from "../composer/RichComposer";
import { resolveDeviceType } from "../notifications";
import {
  getActiveDiffCompareKey,
  getDiffCompareOverride,
} from "../store/code_review_store";
import {
  applyDiffStreamEvent,
  getGitDiff,
  normalizeSurfaceCwd,
  setGitDiff,
} from "../store/repository_surface_store";
import { clearWorkspaceAttention } from "../store/workspace_attention_store";
import {
  subscribeCheckoutChanges,
  type DirectoryWorkspaceView,
} from "../store/workspace_catalog_store";
import {
  applyAgentProviderUpdateToTabs,
  filterAgentsForWorkspace,
  findRestorableDraftIdForWorkspace,
  getActiveWorkspaceTabId,
  getClosedWorkspaceTabs,
  getWorkspaceTabItems,
  mapDiffOverrideToSubscribeInput,
  setActiveWorkspaceTabId,
  setWorkspaceTabItems,
  sideDockHasActivePanel,
  sideDockLayout,
  updateWorkspaceTabItems,
  workspaceSidePaneOpen,
  type WorkspaceTabItem,
} from "../store/workspace_tabs_store";

export interface WorkspaceAgentMeta {
  title?: string;
  provider?: string;
  running?: boolean;
}

export interface WorkspaceRealtimeSyncDeps {
  workspace: () => DirectoryWorkspaceView;
  wsIdentity: () => string;
  initialAgentId: () => string | null | undefined;
  initialTerminalId: () => string | undefined;
  initialTabKind: () => "agent" | "terminal" | undefined;
  isDisposed: () => boolean;
  isSuspendedForArchive: () => boolean;
  resolveServerId: () => string;
  activeTab: () => WorkspaceTabItem | null;
  composers: () => ReadonlyMap<string, RichComposerHandle>;
  setLoadingAgents: (loading: boolean) => void;
  setTerminalProfiles: (profiles: TerminalProfileDto[]) => void;
  setActiveCompareKey: (key: string | undefined) => void;
  updateAgentMeta: (updater: (prev: Record<string, WorkspaceAgentMeta>) => Record<string, WorkspaceAgentMeta>) => void;
  syncDockLayout: (key: string, tabs: WorkspaceTabItem[], activeId: string) => void;
  armPromotingTabGuard: (key: string, targetId: string) => number;
  selectPanelAcrossCommit: (key: string, targetId: string, guardSeq: number) => void;
  openTerminalTab: (opts: {
    terminalId?: string;
    profileId?: string;
    title?: string;
    preserveActive?: boolean;
  }) => void;
  refreshHeaderGitStatus: (forceRefresh?: boolean) => Promise<void>;
}

/**
 * Installs Workspace realtime sync effects: agent/terminal discovery,
 * `HostRuntime.onEvent` live updates, checkout change refresh, `client_heartbeat`
 * presence reporting, unread clearing, and Git diff stream subscription lifecycle.
 */
export function attachWorkspaceRealtimeSync(deps: WorkspaceRealtimeSyncDeps): void {
  let hydratedKey = "";

  const updateAgentMetaFromRecords = (records: ReadonlyArray<Record<string, unknown>>) => {
    if (deps.isDisposed() || records.length === 0) return;
    deps.updateAgentMeta((prev) => {
      let changed = false;
      const next = { ...prev };
      for (const a of records) {
        const aid = typeof a.id === "string" ? a.id.trim() : "";
        if (!aid) continue;
        const title =
          typeof a.title === "string" && a.title.trim().length > 0 ? a.title.trim() : undefined;
        const provider = typeof a.provider === "string" ? a.provider : undefined;
        const running = typeof a.status === "string" ? a.status === "running" : undefined;
        const old = next[aid];
        const merged: WorkspaceAgentMeta = {
          title: title ?? old?.title,
          provider: provider ?? old?.provider,
          running: running !== undefined ? running : old?.running,
        };
        if (
          !old ||
          old.title !== merged.title ||
          old.provider !== merged.provider ||
          old.running !== merged.running
        ) {
          next[aid] = merged;
          changed = true;
        }
      }
      return changed ? next : prev;
    });
  };

  const mergeDiscoveredAgents = (
    key: string,
    ws: DirectoryWorkspaceView,
    matching: Array<Record<string, unknown>>,
  ) => {
    if (deps.isDisposed() || matching.length === 0) return;
    updateAgentMetaFromRecords(matching);
    const existing = untracked(() => getWorkspaceTabItems(key));
    const closedIds = new Set(
      untracked(() => getClosedWorkspaceTabs(key).map((item) => item.id)),
    );
    const existingById = new Map(existing.map((item) => [item.id, item] as const));
    const updatesById = new Map<
      string,
      Partial<Extract<WorkspaceTabItem, { kind: "agent" }>>
    >();
    const additions: WorkspaceTabItem[] = [];
    for (const a of matching) {
      const aid = String(a.id ?? "").trim();
      if (!aid) continue;
      const tid = `agent:${aid}`;
      const existingTab = existingById.get(tid);
      if (existingTab) {
        if (existingTab.kind === "agent") {
          const nextProvider =
            typeof a.provider === "string" && a.provider.trim().length > 0
              ? a.provider.trim()
              : existingTab.providerId;
          const nextModel =
            typeof a.model === "string"
              ? a.model
              : a.model === null
                ? undefined
                : existingTab.modelId;
          const nextThinking =
            typeof a.thinking === "string"
              ? a.thinking
              : a.thinking === null
                ? undefined
                : existingTab.thinkingId;
          const nextTitle =
            typeof a.title === "string" && a.title.trim().length > 0
              ? a.title.trim()
              : existingTab.title;
          if (
            nextProvider !== existingTab.providerId ||
            nextModel !== existingTab.modelId ||
            nextThinking !== existingTab.thinkingId ||
            nextTitle !== existingTab.title
          ) {
            updatesById.set(tid, {
              providerId: nextProvider,
              modelId: nextModel,
              thinkingId: nextThinking,
              title: nextTitle,
            });
          }
        }
        continue;
      }
      if (closedIds.has(tid)) continue;
      const created: WorkspaceTabItem = {
        id: tid,
        kind: "agent",
        title: String(a.title ?? ws.title ?? ws.displayName),
        providerId: typeof a.provider === "string" ? a.provider : "pi",
        modelId: typeof a.model === "string" ? a.model : undefined,
        thinkingId: typeof a.thinking === "string" ? a.thinking : undefined,
        agentId: aid,
      };
      existingById.set(tid, created);
      additions.push(created);
    }
    if (updatesById.size === 0 && additions.length === 0) return;
    const updatedExisting =
      updatesById.size > 0
        ? existing.map((item) => {
            const patch = updatesById.get(item.id);
            return patch && item.kind === "agent" ? { ...item, ...patch } : item;
          })
        : existing;
    const next = [...updatedExisting, ...additions];
    if (additions.length === 0) {
      setWorkspaceTabItems(key, next);
      return;
    }
    const currentActive = untracked(() => getActiveWorkspaceTabId(key));
    const nextActive =
      currentActive && next.some((item) => item.id === currentActive)
        ? currentActive
        : additions[0].id;
    batch(() => {
      setWorkspaceTabItems(key, next);
      setActiveWorkspaceTabId(key, nextActive);
      deps.syncDockLayout(key, next, nextActive);
    });
  };

  const applyProviderPatchToAgentTab = (
    key: string,
    agentId: string,
    nextProvider: string,
    nextModel?: string | null,
    nextThinking?: string | null,
  ) => {
    const trimmedId = agentId.trim();
    const trimmedProvider = nextProvider.trim();
    if (!trimmedId || !trimmedProvider || deps.isDisposed()) return;
    updateAgentMetaFromRecords([{ id: trimmedId, provider: trimmedProvider }]);
    const tid = `agent:${trimmedId}`;
    updateWorkspaceTabItems((prev) => {
      const list = prev[key];
      if (!list || !list.some((item) => item.id === tid)) return prev;
      const res = applyAgentProviderUpdateToTabs(list, {
        agentId: trimmedId,
        providerId: trimmedProvider,
        modelId: nextModel,
        thinkingId: nextThinking,
      });
      return res.changed ? { ...prev, [key]: res.tabs } : prev;
    });
  };

  const syncWorkspaceAgents = (key: string, ws: DirectoryWorkspaceView, showSpinner: boolean) => {
    if (showSpinner) {
      queueMicrotask(() => {
        if (!deps.isDisposed()) deps.setLoadingAgents(true);
      });
    }
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(ws.hostId);
      const apiRef = api;
      const profilesTask = apiRef
        .listTerminalProfiles()
        .then((list) => {
          if (!deps.isDisposed()) deps.setTerminalProfiles(list);
        })
        .catch(() => {
          // Optional profile fetch.
        });
      const agentsTask = apiRef
        .listAgents(false, false)
        .then((raw) => {
          if (deps.isDisposed()) return;
          const payload = (raw as {
            payload?: {
              entries?: Array<Record<string, unknown>>;
              agents?: Array<Record<string, unknown>>;
            };
          })?.payload;
          const allAgents = Array.isArray(payload?.entries)
            ? payload.entries
            : Array.isArray(payload?.agents)
              ? payload.agents
              : [];
          const matching = filterAgentsForWorkspace(allAgents, ws.workspaceId);
          mergeDiscoveredAgents(key, ws, matching);
        })
        .catch(() => {
          // Offline host or empty agents list.
        });
      const terminalsTask = apiRef
        .listTerminals(null, ws.workspaceId)
        .then((terms) => {
          if (deps.isDisposed() || !Array.isArray(terms)) return;
          const existing = untracked(() => getWorkspaceTabItems(key));
          const closedItems = untracked(() => getClosedWorkspaceTabs(key));
          const hadActive = Boolean(untracked(() => getActiveWorkspaceTabId(key)));
          for (const term of terms) {
            if (!term.alive || !term.terminalId) continue;
            const alreadyBound = existing.some(
              (item) =>
                item.kind === "terminal" &&
                (item.terminalId === term.terminalId ||
                  item.terminalIds?.includes(term.terminalId) ||
                  item.id === `terminal:${term.terminalId}`),
            );
            const wasClosed = closedItems.some(
              (item) =>
                item.id === `terminal:${term.terminalId}` ||
                (item.kind === "terminal" &&
                  (item.terminalId === term.terminalId ||
                    item.terminalIds?.includes(term.terminalId))),
            );
            if (alreadyBound || wasClosed) continue;
            deps.openTerminalTab({
              terminalId: term.terminalId,
              title: term.title,
              profileId: term.profileId ?? undefined,
              preserveActive: hadActive,
            });
          }
        })
        .catch(() => {
          // Optional surviving terminal recovery.
        });
      void Promise.allSettled([profilesTask, agentsTask, terminalsTask]).finally(() => {
        apiRef.dispose();
        if (showSpinner && !deps.isDisposed()) deps.setLoadingAgents(false);
      });
    } catch {
      api?.dispose();
      if (showSpinner) {
        queueMicrotask(() => {
          if (!deps.isDisposed()) deps.setLoadingAgents(false);
        });
      }
    }
  };

  // Hydrate workspace agents & subscribe to live HostRuntime events keyed by stable `wsIdentity`.
  effect(() => {
    const key = deps.wsIdentity();
    const ws = untracked(() => deps.workspace());

    queueMicrotask(() => {
      if (deps.isDisposed()) return;
      const shouldFetch = hydratedKey !== key;
      hydratedKey = key;
      if (shouldFetch) {
        const hadTabs = untracked(() => getWorkspaceTabItems(key).length > 0);
        syncWorkspaceAgents(key, ws, !hadTabs);
        void deps.refreshHeaderGitStatus(false);
        void draftStore.hydrateFromStorage().then(() => {
          if (deps.isDisposed() || untracked(() => deps.wsIdentity()) !== key) return;
          if (
            deps.initialAgentId() ||
            deps.initialTerminalId() ||
            deps.initialTabKind() === "terminal"
          ) {
            return;
          }
          const existing = untracked(() => getWorkspaceTabItems(key));
          if (existing.some((item) => item.kind === "agent" || item.kind === "draft")) {
            return;
          }
          const closedIds = new Set(
            untracked(() => getClosedWorkspaceTabs(key).map((item) => item.id)),
          );
          const restoredId = findRestorableDraftIdForWorkspace(ws.workspaceId);
          if (!restoredId || closedIds.has(restoredId)) return;
          const hadActive = Boolean(untracked(() => getActiveWorkspaceTabId(key)));
          const restoredTab: WorkspaceTabItem = {
            id: restoredId,
            kind: "draft",
            title: t("workspaceHeader.newAgentDraftTitle"),
          };
          const next = [...existing, restoredTab];
          const nextActive = hadActive
            ? untracked(() => getActiveWorkspaceTabId(key)!)
            : restoredId;
          const guardSeq = !hadActive ? deps.armPromotingTabGuard(key, restoredId) : 0;
          batch(() => {
            setWorkspaceTabItems(key, next);
            setActiveWorkspaceTabId(key, nextActive);
            deps.syncDockLayout(key, next, nextActive);
          });
          if (!hadActive) {
            deps.selectPanelAcrossCommit(key, restoredId, guardSeq);
          }
          queueMicrotask(() => {
            if (deps.isDisposed()) return;
            const handle = deps.composers().get(`${key}:${restoredId}`);
            void handle?.reloadDraft();
          });
        });
      }
    });

    let stopHostEvents: (() => void) | null = null;
    let effectActive = true;
    void HostRuntime.onEvent((ev) => {
      if (deps.isDisposed() || !effectActive || ev.hostId !== ws.hostId) return;
      if (ev.kind === "connected" || ev.kind === "subscriptionsRestored") {
        syncWorkspaceAgents(key, ws, false);
        void deps.refreshHeaderGitStatus(false);
        return;
      }
      if (ev.kind === "notification" && ev.detail) {
        try {
          const parsed = JSON.parse(ev.detail) as {
            type?: string;
            payload?: {
              agent?: Record<string, unknown>;
              agentId?: string;
              provider?: string;
              toProvider?: string;
              model?: string | null;
              toModel?: string | null;
              thinking?: string | null;
              event?: {
                type?: string;
                kind?: string;
                toProvider?: string;
                toModel?: string | null;
              };
            };
          };
          if (
            (parsed?.type === "agent_update" ||
              parsed?.type === "agent_status" ||
              parsed?.type === "provider_switched") &&
            parsed.payload?.agent
          ) {
            updateAgentMetaFromRecords([parsed.payload.agent]);
            const matching = filterAgentsForWorkspace(
              [parsed.payload.agent],
              ws.workspaceId,
            );
            mergeDiscoveredAgents(key, ws, matching);
          } else if (
            parsed?.type === "provider_switched" &&
            typeof parsed.payload?.agentId === "string"
          ) {
            const nextProvider =
              typeof parsed.payload.toProvider === "string"
                ? parsed.payload.toProvider
                : typeof parsed.payload.provider === "string"
                  ? parsed.payload.provider
                  : "";
            if (nextProvider) {
              applyProviderPatchToAgentTab(
                key,
                parsed.payload.agentId,
                nextProvider,
                parsed.payload.toModel !== undefined
                  ? parsed.payload.toModel
                  : parsed.payload.model,
                parsed.payload.thinking,
              );
            }
          } else if (
            parsed?.type === "agent_stream" &&
            typeof parsed.payload?.agentId === "string" &&
            (parsed.payload.event?.type === "provider_switch" ||
              parsed.payload.event?.kind === "provider_switch") &&
            typeof parsed.payload.event?.toProvider === "string"
          ) {
            applyProviderPatchToAgentTab(
              key,
              parsed.payload.agentId,
              parsed.payload.event.toProvider,
              parsed.payload.event.toModel,
            );
          }
        } catch {
          // Non-JSON notification payload.
        }
      }
    }).then((stop) => {
      if (!effectActive || deps.isDisposed()) {
        stop();
      } else {
        stopHostEvents = stop;
      }
    });

    const stopCheckoutChanges = subscribeCheckoutChanges((ev) => {
      if (deps.isDisposed() || !effectActive || deps.isSuspendedForArchive()) return;
      if (ev.hostId !== ws.hostId) return;
      const matchesWs = Boolean(ev.workspaceId && ev.workspaceId === ws.workspaceId);
      const matchesCwd = Boolean(
        ev.cwd && ws.cwd && normalizeSurfaceCwd(ev.cwd) === normalizeSurfaceCwd(ws.cwd),
      );
      if (!matchesWs && !matchesCwd) return;
      void deps.refreshHeaderGitStatus(true);
      const cmpKey = getActiveDiffCompareKey(ws.workspaceId);
      const server = deps.resolveServerId();
      const diffOpen =
        untracked(() => deps.activeTab()?.kind === "diff") ||
        untracked(
          () =>
            workspaceSidePaneOpen() &&
            sideDockHasActivePanel(sideDockLayout().center, "changes"),
        );
      if (diffOpen || getGitDiff(server, ws.cwd || ".", cmpKey)) {
        const override = getDiffCompareOverride(ws.workspaceId);
        let diffApi: HostApi | null = null;
        try {
          diffApi = HostRuntime.getApi(ws.hostId);
          const diffApiRef = diffApi;
          void diffApiRef
            .checkoutDiffGet(ws.cwd, {
              mode: override?.mode ?? "working_tree",
            })
            .then((snap) => {
              if (!deps.isDisposed() && effectActive) {
                setGitDiff(server, ws.cwd, snap, cmpKey);
                deps.setActiveCompareKey(cmpKey);
              }
            })
            .catch(() => {})
            .finally(() => diffApiRef.dispose());
        } catch {
          diffApi?.dispose();
        }
      }
    });

    return () => {
      effectActive = false;
      stopCheckoutChanges();
      stopHostEvents?.();
      stopHostEvents = null;
    };
  });

  // Keep commandBus context flags (`editor`, `diff`) and presence focus synced on active tab changes.
  let lastReportedPresenceKey = "";
  effect(() => {
    const tab = deps.activeTab();
    const ws = deps.workspace();
    const isEditor = tab?.kind === "editor";
    const isDiff = tab?.kind === "diff";
    const focusedAgentId = tab?.kind === "agent" ? tab.agentId : null;
    const focusedTerminalId = tab?.kind === "terminal" ? (tab.terminalId ?? null) : null;
    const presenceKey = `${ws.hostId}:${ws.workspaceId}:${focusedAgentId ?? ""}:${focusedTerminalId ?? ""}`;
    const shouldReportPresence = presenceKey !== lastReportedPresenceKey;
    if (shouldReportPresence) {
      lastReportedPresenceKey = presenceKey;
    }
    queueMicrotask(() => {
      if (deps.isDisposed()) return;
      commandBus.setContextFlag("editor", isEditor);
      commandBus.setContextFlag("diff", isDiff);
      if (!shouldReportPresence) return;
      let api: HostApi | null = null;
      try {
        api = HostRuntime.getApi(ws.hostId);
        api.sendNotification({
          type: "client_heartbeat",
          deviceType: resolveDeviceType({ desktop: platform.desktop, os: platform.os }),
          focusedAgentId,
          focusedTerminalId,
          lastActivityAt: new Date().toISOString(),
          appVisible: lifecycle() === "active",
        });
      } catch {
        // Presence reporting is strictly fail-open.
      } finally {
        api?.dispose();
      }
    });
  });

  // Clear unread/attention state whenever the active workspace is visible and focused.
  effect(() => {
    const ws = deps.workspace();
    if (lifecycle() !== "active") return;
    if (!ws.unread && !ws.attentionReason) return;
    queueMicrotask(() => {
      if (!deps.isDisposed()) {
        void clearWorkspaceAttention(ws.hostId, ws.workspaceId).catch(() => {});
      }
    });
  });

  // Live Git diff subscription whenever side-pane Changes OR a main diff tab is visible.
  effect(() => {
    if (deps.isSuspendedForArchive()) return;
    const sideLayout = sideDockLayout();
    const sideVisible =
      workspaceSidePaneOpen() && sideDockHasActivePanel(sideLayout.center, "changes");
    const mainDiffVisible = deps.activeTab()?.kind === "diff";
    if (!sideVisible && !mainDiffVisible) return;
    const ws = deps.workspace();
    const hostId = ws.hostId;
    const cwd = ws.cwd;
    const wsId = ws.workspaceId;
    const server = deps.resolveServerId();
    const override = getDiffCompareOverride(wsId);
    const subInput = mapDiffOverrideToSubscribeInput(cwd, wsId, override);

    let active = true;
    let subscriptionId: string | null = null;
    let subscribeInFlight = false;
    let api: HostApi | null = null;
    let stopDiffEvents: (() => void) | null = null;
    try {
      api = HostRuntime.getApi(hostId);
      const apiRef = api;
      stopDiffEvents = apiRef.onDiffEvent(cwd, (ev) => {
        if (!active || deps.isSuspendedForArchive()) return;
        const cmpKey = getActiveDiffCompareKey(wsId);
        applyDiffStreamEvent(ev);
        setGitDiff(ev.serverId, ev.cwd, ev.snapshot, cmpKey);
        deps.setActiveCompareKey(cmpKey);
        void deps.refreshHeaderGitStatus(false);
      });
      subscribeInFlight = true;
      void apiRef
        .diffSubscribe(subInput)
        .then(async (sub) => {
          subscribeInFlight = false;
          if (!active) {
            try {
              await apiRef.diffUnsubscribe(sub.subscriptionId, wsId);
            } catch {
              // Best-effort unsubscribe on early teardown.
            }
            apiRef.dispose();
            return;
          }
          subscriptionId = sub.subscriptionId;
          const cmpKey = getActiveDiffCompareKey(wsId);
          deps.setActiveCompareKey(cmpKey);
          const existingSnap =
            getGitDiff(server, cwd, cmpKey) ?? getGitDiff(server, cwd, sub.compareKey);
          if (sub.reused && !existingSnap) {
            try {
              const snap = await apiRef.checkoutDiffGet(cwd, {
                mode: override?.mode ?? "working_tree",
              });
              if (active) {
                setGitDiff(server, cwd, snap, sub.compareKey);
                setGitDiff(server, cwd, snap, cmpKey);
              }
            } catch {
              // Non-git directory.
            }
          } else if (existingSnap && !getGitDiff(server, cwd, cmpKey)) {
            setGitDiff(server, cwd, existingSnap, cmpKey);
          }
        })
        .catch(() => {
          subscribeInFlight = false;
          if (!active) {
            apiRef.dispose();
          }
        });
    } catch {
      subscribeInFlight = false;
      api?.dispose();
    }
    return () => {
      active = false;
      stopDiffEvents?.();
      if (api) {
        const apiToClose = api;
        const subToClose = subscriptionId;
        if (subToClose) {
          void apiToClose
            .diffUnsubscribe(subToClose, wsId)
            .catch(() => {})
            .finally(() => apiToClose.dispose());
        } else if (!subscribeInFlight) {
          apiToClose.dispose();
        }
      }
    };
  });
}

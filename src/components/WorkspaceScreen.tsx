import {
  batch,
  cleanup,
  Clipboard,
  computed,
  effect,
  platform,
  reduceMotion,
  signal,
  Text,
  untracked,
  View,
  type JSX,
  type Point,
  type ViewRef,
} from "nsh";
import { t } from "nsh/i18n";
import { isAvailable as desktopAvailable, titleBar } from "nsh/desktop";
import { HostRuntime, type HostApi, type TerminalProfileDto } from "lyrel-native";
import {
  COMMAND_IDS,
  commandBus,
  formatShortcutLabel,
  GLOBAL_NON_OVERLAY_WHEN,
  type CommandDefinition,
} from "../actions";
import type { RichComposerHandle } from "../composer/RichComposer";
import type { SubagentTrackItem } from "../composer";
import {
  blockedKindIcon,
  formatBlockedKindLabel,
  formatProgramStatusTooltip,
  type TerminalProgramStatusSummary,
} from "./terminal_utils";
import { isRemoteHostUrl } from "../browser";
import {
  clearPreservedEditorDraft,
  closeWorkspaceTab,
  getEditorDirtyPaths,
  requestActiveEditorSave,
  setEditorDirty,
} from "../store/editor_buffers_store";
import { fileBasename } from "../editor/file_routing";
import { ExplorerSidebar } from "../explorer";
import type { ForkResultEvent } from "../agent_session/AgentSessionPane";
import {
  findPluginPanel,
  listPluginPanels,
  resolveFileTakeoverPanel,
  resolvePluginPanelIdentity,
  resolvePluginTitle,
  translatePlugin,
  type PluginPanelContribution,
  type PluginPanelLocation,
} from "../plugins";
import {
  clearPluginPanelOpenRequest,
  pendingPluginPanelOpenRequest,
} from "../plugins/host_sync";
import {
  activePluginWorkspaceId,
  publishPluginActiveWorkspaceId,
} from "../plugins/frozen_state";
import { navigate, type AppRoute } from "../router";
import {
  getActiveDiffCompareKey,
  getDiffCompareOverride,
  getEditorJumpTarget,
  setDiffFocusTarget,
  setEditorJumpTarget,
} from "../store/code_review_store";
import { setGitDiff } from "../store/repository_surface_store";
import { setFocusMode, setShellStatusBanner } from "../store";
import {
  Button,
  ContextMenu,
  DockArea,
  Icon,
  IconButton,
  Menu,
  MenuItem,
  MenuSeparator,
  motionDuration,
  motionReducedDuration,
  ResizablePanel,
  ResizablePanelGroup,
  Spinner,
  Tooltip,
  type DockAreaLayout,
  type DockAreaRef,
} from "../ui";
import {
  recordArchivedAgent,
  refreshArchivedAgents,
  type ArchivedAgentSummary,
} from "../store/archived_agents_store";
import { ArchivedAgentsLauncherList } from "./ArchivedAgents";
import {
  WorkspaceTabRenameModal,
  type RenamingWorkspaceTab,
} from "./WorkspaceTabRenameModal";
import {
  hostsMirror,
  type DirectoryWorkspaceView,
} from "../store/workspace_catalog_store";
import {
  applyWorkspaceDockLayoutEvent,
  clearActiveSideDockRefIf,
  closeWorkspaceTabState,
  getActiveSideDockPanel,
  getActiveWorkspaceTabId,
  getClosedWorkspaceTabs,
  getWorkspaceDockLayout,
  getWorkspaceTabItems,
  openWorkspaceSidePaneTab,
  persistSideDockLayout,
  reconcileDockLayout,
  reopenWorkspaceTabState,
  replaceWorkspaceTabInPlaceState,
  resolveWorkspacePanelActiveEvent,
  setActiveSideDockRef,
  setActiveWorkspaceSideDock,
  setActiveWorkspaceTabId,
  setClosedWorkspaceTabs,
  setSelectedExplorerPluginPanel,
  setSidePaneSize,
  setSidePaneTab,
  setWorkspaceDockLayout,
  setWorkspaceTabItems,
  SIDE_PANE_TAB_IDS,
  sideDockLayout,
  sidePaneSize,
  sidePaneTabIcon,
  sidePaneTabLabel,
  splitDockLayoutTree,
  toggleWorkspaceSidePane,
  updateWorkspaceTabItems,
  workspaceSidePaneOpen,
  type DockNode,
  type DockPromotionGuard,
  type SidePaneTabKind,
  type WorkspaceShortcutActions,
  type WorkspaceTabItem,
} from "../store/workspace_tabs_store";
import { createWorkspaceGitHeaderController } from "../workspace/workspace_git_header_controller";
import {
  createWorkspaceHandoffCoordinator,
  mapChangeSectionToDiffSection,
} from "../workspace/workspace_handoff_coordinator";
import {
  attachWorkspaceRealtimeSync,
  type WorkspaceAgentMeta,
} from "../workspace/workspace_realtime_sync";
import { WorkspaceHeaderBar } from "../workspace/WorkspaceHeaderBar";
import {
  WorkspaceNewTabMenu,
  workspaceShortcutLabel,
} from "../workspace/WorkspaceNewTabMenu";
import {
  renderWorkspaceMainTabBody,
  renderWorkspaceSidePanePanel,
  renderWorkspaceTabIcon,
  resolveWorkspaceWorkflowProjectRoot,
  type WorkspacePaneRendererContext,
} from "../workspace/WorkspacePaneRenderer";

const workspaceEditorSaveDefs = new WeakSet<CommandDefinition>();

export interface WorkspaceScreenProps {
  /** Active workspace being displayed. */
  workspace: DirectoryWorkspaceView;
  /** Whether the left sidebar is open (controls collapsed top-left controls). */
  sidebarOpen: boolean;
  /** Hides workspace chrome while the shell is in Focus mode. */
  focusMode?: boolean;
  /** Optional initial agent ID to focus immediately (e.g. right after New Workspace launch). */
  initialAgentId?: string | null;
  /** Optional initial provider/model/thinking hints from New Workspace launch. */
  initialProvider?: string;
  initialModel?: string;
  initialThinking?: string;
  /** Optional initial tab kind when opening a terminal workspace directly. */
  initialTabKind?: "agent" | "terminal";
  /** Optional existing terminal ID to attach/focus directly. */
  initialTerminalId?: string;
  /** Reports the live `DockAreaRef` and split helpers back to `AppShell`. */
  onDockRefChange?: (
    ref: DockAreaRef | null,
    actions?: WorkspaceShortcutActions | null,
  ) => void;
  /** Toggle left sidebar visibility. */
  onToggleSidebar: () => void;
  /** Navigate to New Workspace screen. */
  onNewWorkspace: () => void;
  /** Open route in new desktop window (supports optional pop-out drop placement). */
  onOpenInNewWindow?: (route: AppRoute, placement?: { origin?: Point; defaultPosition?: "center" }) => void;
  /** Archive this workspace. */
  onArchiveWorkspace?: (ws: DirectoryWorkspaceView) => void;
}

/**
 * Thin orchestrator for the main **Workspace** screen:
 * - Wires `WorkspaceHeaderBar`, `WorkspacePaneRenderer`, `WorkspaceNewTabMenu`,
 *   `workspace_git_header_controller`, `workspace_handoff_coordinator`, and `workspace_realtime_sync`.
 * - Preserves stable `DockArea` layout and panel mount keys across updates.
 */
export function WorkspaceScreen(props: WorkspaceScreenProps): JSX.Element {
  const wsKey = () => `${props.workspace.hostId}:${props.workspace.workspaceId}`;
  const wsIdentity = computed(() => `${props.workspace.hostId}:${props.workspace.workspaceId}`);

  effect(() => {
    const key = wsKey();
    untracked(() => setActiveWorkspaceSideDock(key));
  });
  effect(() => {
    const wid = props.workspace.workspaceId;
    untracked(() => publishPluginActiveWorkspaceId(wid));
  });
  cleanup(() => {
    const wid = props.workspace.workspaceId;
    if (activePluginWorkspaceId() === wid) {
      publishPluginActiveWorkspaceId(null);
    }
  });

  const loadingAgents = signal(false);
  const activeCompareKey = signal<string | undefined>(undefined);
  const terminalProfiles = signal<TerminalProfileDto[]>([]);
  const composers = signal<ReadonlyMap<string, RichComposerHandle>>(new Map());
  const renamingTab = signal<RenamingWorkspaceTab | null>(null);
  const agentMetaById = signal<Record<string, WorkspaceAgentMeta>>({});
  const suspendingHandlesForArchive = signal(false);

  let disposed = false;
  const newTabMenuOpen = signal(false);
  const newTabMenuPos = signal<{ left: number; top: number }>({ left: 16, top: 40 });
  const newTabArchivedPage = signal(false);
  let rootRef: ViewRef | null = null;
  let newTabAnchorRef: ViewRef | null = null;
  let menuSurfaceRef: ViewRef | null = null;
  let popNewTabOverlay: (() => void) | null = null;
  let newTabMenuTimer: ReturnType<typeof setTimeout> | null = null;

  let lastAppliedExplicitRouteKey = "";
  let dockRef: DockAreaRef | null = null;
  let localSideDockRef: DockAreaRef | null = null;
  let nextTerminalSeq = 0;
  let nextDraftSeq = 0;
  let nextEditorJumpNonce = 0;
  let nextDiffFocusNonce = 0;
  let promotingTabSeq = 0;
  let promotingTabGuard: DockPromotionGuard | null = null;
  let promotingGuardTimer: ReturnType<typeof setTimeout> | null = null;
  let selectPanelTimer: ReturnType<typeof setTimeout> | null = null;
  let restoreWatchersTimer: ReturnType<typeof setTimeout> | null = null;

  const detachNewTabOverlay = () => {
    popNewTabOverlay?.();
    popNewTabOverlay = null;
  };

  const closeNewTabMenu = (restoreFocus = false) => {
    if (newTabMenuTimer !== null) {
      clearTimeout(newTabMenuTimer);
      newTabMenuTimer = null;
    }
    detachNewTabOverlay();
    newTabArchivedPage.set(false);
    newTabMenuOpen.set(false);
    if (restoreFocus) {
      menuSurfaceRef?.blur();
    }
  };

  const openNewTabMenu = () => {
    if (disposed) return;
    if (newTabMenuTimer !== null) {
      clearTimeout(newTabMenuTimer);
      newTabMenuTimer = null;
    }
    newTabArchivedPage.set(false);
    newTabMenuOpen.set(true);
    if (!popNewTabOverlay) {
      popNewTabOverlay = commandBus.pushOverlay({
        id: "workspace-new-tab-menu",
        dismiss: () => closeNewTabMenu(true),
      });
    }
    void refreshArchivedAgents(props.workspace.hostId, props.workspace.workspaceId);
    void Promise.all([
      rootRef?.measure() ?? Promise.resolve(null),
      newTabAnchorRef?.measure() ?? Promise.resolve(null),
    ])
      .then(([root, trigger]) => {
        if (disposed || !newTabMenuOpen() || !root || !trigger) return;
        const rawLeft = trigger.pagePosition.x - root.pagePosition.x;
        const maxLeft = Math.max(8, root.bounds.size.width - 224 - 8);
        const left = Math.max(8, Math.min(rawLeft, maxLeft));
        const maxTop = Math.max(36, root.bounds.size.height - 200);
        const rawTop =
          trigger.pagePosition.y - root.pagePosition.y + trigger.bounds.size.height + 4;
        const top = Math.max(36, Math.min(rawTop, maxTop));
        newTabMenuPos.set({ left, top });
      })
      .catch(() => {});
    queueMicrotask(() => {
      if (!disposed && newTabMenuOpen()) {
        menuSurfaceRef?.focus();
      }
    });
  };

  const clearPromotingTabGuard = () => {
    promotingTabGuard = null;
    if (promotingGuardTimer !== null) {
      clearTimeout(promotingGuardTimer);
      promotingGuardTimer = null;
    }
    if (selectPanelTimer !== null) {
      clearTimeout(selectPanelTimer);
      selectPanelTimer = null;
    }
  };

  const armPromotingTabGuard = (key: string, targetId: string): number => {
    if (promotingGuardTimer !== null) {
      clearTimeout(promotingGuardTimer);
      promotingGuardTimer = null;
    }
    if (selectPanelTimer !== null) {
      clearTimeout(selectPanelTimer);
      selectPanelTimer = null;
    }
    const seq = ++promotingTabSeq;
    promotingTabGuard = { key, targetId, seq };
    promotingGuardTimer = setTimeout(() => {
      promotingGuardTimer = null;
      if (promotingTabGuard?.seq === seq) {
        promotingTabGuard = null;
      }
    }, 450);
    return seq;
  };

  const selectPanelAcrossCommit = (key: string, targetId: string, guardSeq: number) => {
    dockRef?.selectPanel(targetId);
    queueMicrotask(() => {
      if (disposed) return;
      if (
        untracked(() => getActiveWorkspaceTabId(key)) === targetId &&
        (!promotingTabGuard || promotingTabGuard.seq === guardSeq)
      ) {
        dockRef?.selectPanel(targetId);
      }
    });
    if (selectPanelTimer !== null) {
      clearTimeout(selectPanelTimer);
      selectPanelTimer = null;
    }
    selectPanelTimer = setTimeout(() => {
      selectPanelTimer = null;
      if (disposed) return;
      if (
        untracked(() => getActiveWorkspaceTabId(key)) === targetId &&
        (!promotingTabGuard || promotingTabGuard.seq === guardSeq)
      ) {
        dockRef?.selectPanel(targetId);
      }
    }, 32);
  };

  const resolveServerId = (): string =>
    hostsMirror().find((h) => h.hostId === props.workspace.hostId)?.serverId ??
    props.workspace.hostId;

  const isHostRemote = (): boolean => {
    const host = hostsMirror().find((h) => h.hostId === props.workspace.hostId);
    if (!host) return false;
    if (host.transport === "relay" || host.transport === "sshTunnel") return true;
    return isRemoteHostUrl(host.url);
  };

  const findDockGroupIdForPanel = (node: DockNode | null | undefined, panelId: string): number | null => {
    if (!node) return null;
    if (node.type === "tabs") {
      return node.panels.includes(panelId) ? (node.id ?? null) : null;
    }
    for (const child of node.children) {
      const found = findDockGroupIdForPanel(child, panelId);
      if (found !== null) return found;
    }
    return null;
  };

  const findFirstDockGroupId = (node: DockNode | null | undefined): number | null => {
    if (!node) return null;
    if (node.type === "tabs") return node.id ?? null;
    for (const child of node.children) {
      const found = findFirstDockGroupId(child);
      if (found !== null) return found;
    }
    return null;
  };

  const buildSingleGroupLayout = (tabs: WorkspaceTabItem[], activeId: string): DockAreaLayout => {
    const idx = Math.max(0, tabs.findIndex((item) => item.id === activeId));
    return {
      center: {
        type: "split",
        id: 1,
        axis: "horizontal",
        children: [
          {
            type: "tabs",
            id: 2,
            panels: tabs.map((item) => item.id),
            activeIndex: tabs.length > 0 ? idx : 0,
          },
        ],
      },
    };
  };

  const currentTabs = (): WorkspaceTabItem[] => getWorkspaceTabItems(wsKey());
  const currentClosedTabs = (): WorkspaceTabItem[] => getClosedWorkspaceTabs(wsKey());
  const showEmptyFocusExitBar = computed(
    () => Boolean(props.focusMode) && currentTabs().length === 0,
  );
  const showLoadingEmptyOverlay = computed(
    () => loadingAgents() && currentTabs().length === 0,
  );

  const activeTabId = (): string => {
    const key = wsKey();
    const tabs = getWorkspaceTabItems(key);
    const saved = getActiveWorkspaceTabId(key);
    if (saved && tabs.some((item) => item.id === saved)) {
      return saved;
    }
    return tabs[0]?.id ?? "";
  };

  const activeTab = (): WorkspaceTabItem | null => {
    const id = activeTabId();
    return currentTabs().find((item) => item.id === id) ?? null;
  };

  const currentDockLayout = (): DockAreaLayout => {
    const key = wsKey();
    const existing = getWorkspaceDockLayout(key);
    if (existing) return existing;
    return buildSingleGroupLayout(currentTabs(), activeTabId());
  };

  const syncDockLayout = (key: string, tabs: WorkspaceTabItem[], activeId: string) => {
    setWorkspaceDockLayout(
      key,
      reconcileDockLayout(
        getWorkspaceDockLayout(key),
        tabs.map((item) => item.id),
        activeId,
      ),
    );
  };

  const setTabsForCurrent = (next: WorkspaceTabItem[], activeId?: string) => {
    const key = wsKey();
    const resolvedActive =
      activeId !== undefined ? activeId : getActiveWorkspaceTabId(key) ?? next[0]?.id ?? "";
    batch(() => {
      setWorkspaceTabItems(key, next);
      if (activeId !== undefined) {
        setActiveWorkspaceTabId(key, activeId);
      }
      syncDockLayout(key, next, resolvedActive);
    });
  };

  const pushOrFocusTab = (tab: WorkspaceTabItem) => {
    const key = wsKey();
    const existing = currentTabs();
    const found = existing.find((tItem) => tItem.id === tab.id);
    const targetId = found ? found.id : tab.id;
    const guardSeq = armPromotingTabGuard(key, targetId);
    if (found) {
      batch(() => {
        setActiveWorkspaceTabId(key, found.id);
        syncDockLayout(key, existing, found.id);
      });
      selectPanelAcrossCommit(key, found.id, guardSeq);
      return;
    }
    setTabsForCurrent([...existing, tab], tab.id);
    selectPanelAcrossCommit(key, tab.id, guardSeq);
  };

  const closeTab = (tabId: string, opts?: { skipHistory?: boolean }) => {
    clearPromotingTabGuard();
    const key = wsKey();
    const existing = getWorkspaceTabItems(key);
    const idx = existing.findIndex((tItem) => tItem.id === tabId);
    if (idx < 0) return;
    const closingTab = existing[idx];
    if (closingTab.kind === "editor" && closingTab.filePath) {
      const wsId = props.workspace.workspaceId;
      const norm = closingTab.filePath.trim().replace(/\\/g, "/").replace(/^(?:\.\/)+/, "").replace(/^\/+/, "");
      clearPreservedEditorDraft(wsId, norm);
      closeWorkspaceTab(wsId, `file:${norm}`);
      setEditorDirty(wsId, norm, false);
      const jump = getEditorJumpTarget(wsId);
      if (jump?.path && jump.path.trim().replace(/\\/g, "/").replace(/^(?:\.\/)+/, "").replace(/^\/+/, "") === norm) {
        setEditorJumpTarget(wsId, null);
      }
    }
    if (opts?.skipHistory) {
      const remaining = existing.filter((tItem) => tItem.id !== tabId);
      const curActive = activeTabId();
      const nextActive =
        curActive === tabId
          ? remaining[Math.min(idx, remaining.length - 1)]?.id ?? ""
          : curActive;
      setTabsForCurrent(remaining, nextActive);
      return;
    }
    const history = closeWorkspaceTabState(
      {
        tabs: existing,
        closed: getClosedWorkspaceTabs(key),
        activeId: activeTabId(),
      },
      tabId,
    );
    setClosedWorkspaceTabs(key, history.closed);
    setTabsForCurrent(history.tabs, history.activeId);
  };

  const reopenClosedTab = () => {
    const key = wsKey();
    const closed = getClosedWorkspaceTabs(key);
    if (closed.length === 0) return;
    const history = reopenWorkspaceTabState({
      tabs: getWorkspaceTabItems(key),
      closed,
      activeId: activeTabId(),
    });
    setClosedWorkspaceTabs(key, history.closed);
    setTabsForCurrent(history.tabs, history.activeId);
  };

  const closeTabsMatching = (predicate: (tab: WorkspaceTabItem, index: number) => boolean) => {
    const key = wsKey();
    const existing = getWorkspaceTabItems(key);
    const removed: WorkspaceTabItem[] = [];
    const kept: WorkspaceTabItem[] = [];
    existing.forEach((tab, idx) => {
      if (predicate(tab, idx)) removed.push(tab);
      else kept.push(tab);
    });
    if (removed.length === 0) return;
    const prevClosed = getClosedWorkspaceTabs(key);
    const nextClosed = [...removed.reverse(), ...prevClosed].slice(0, 12);
    setClosedWorkspaceTabs(key, nextClosed);
    const curActive = activeTabId();
    const nextActive = kept.some((tItem) => tItem.id === curActive)
      ? curActive
      : kept[0]?.id ?? "";
    setTabsForCurrent(kept, nextActive);
  };

  const replaceTabInPlace = (oldTabId: string, nextTab: WorkspaceTabItem) => {
    const key = wsKey();
    const prevTabs = untracked(() => getWorkspaceTabItems(key));
    const prevLayout = untracked(() => getWorkspaceDockLayout(key));
    const prevActive = untracked(
      () => getActiveWorkspaceTabId(key) ?? prevTabs[0]?.id ?? "",
    );
    const res = replaceWorkspaceTabInPlaceState(
      { tabs: prevTabs, layout: prevLayout, activeId: prevActive },
      oldTabId,
      nextTab,
    );
    const guardSeq = res.wasActive ? armPromotingTabGuard(key, nextTab.id) : 0;
    batch(() => {
      setWorkspaceTabItems(key, res.tabs);
      setActiveWorkspaceTabId(key, res.activeId);
      setWorkspaceDockLayout(key, res.layout);
    });
    if (res.wasActive) {
      selectPanelAcrossCommit(key, nextTab.id, guardSeq);
    }
  };

  const nextDraftTabId = (): string => {
    const tabs = untracked(() => currentTabs());
    return tabs.some((item) => item.kind === "draft" && item.id === "draft")
      ? `draft:${Date.now()}:${++nextDraftSeq}`
      : "draft";
  };

  const openDraftAgentTab = (initial?: {
    providerId?: string;
    modelId?: string;
    modeId?: string | null;
    thinkingId?: string | null;
    providerOptions?: Record<string, unknown>;
  }) => {
    pushOrFocusTab({
      id: nextDraftTabId(),
      kind: "draft",
      title: t("workspaceHeader.newAgentDraftTitle"),
      providerId: initial?.providerId,
      modelId: initial?.modelId,
      modeId: initial?.modeId ?? null,
      thinkingId: initial?.thinkingId ?? null,
      providerOptions: initial?.providerOptions,
    });
  };

  const createNewAgentTab = async (preferredProvider?: string) => {
    openDraftAgentTab(preferredProvider ? { providerId: preferredProvider } : undefined);
  };

  const openArchivedAgentTab = (agent: ArchivedAgentSummary) => {
    pushOrFocusTab({
      id: `agent:${agent.id}`,
      kind: "agent",
      title: agent.title || t("agentList.fallbackTitle"),
      agentId: agent.id,
      providerId: agent.provider,
    });
  };

  const openTerminalTab = (
    opts?: {
      terminalId?: string;
      profileId?: string;
      title?: string;
      cwd?: string;
      autoCreateCommand?: string;
      autoCreateArgs?: readonly string[];
      preserveActive?: boolean;
    },
    _unused?: undefined,
    splitPlacement?: "right" | "bottom",
  ) => {
    const existing = untracked(() => currentTabs());
    if (opts?.terminalId) {
      const bound = existing.find(
        (item) =>
          item.kind === "terminal" &&
          (item.terminalId === opts.terminalId ||
            item.terminalIds?.includes(opts.terminalId!) ||
            item.id === `terminal:${opts.terminalId}`),
      );
      if (bound) {
        if (opts.preserveActive) return;
        const key = wsKey();
        const guardSeq = armPromotingTabGuard(key, bound.id);
        setActiveWorkspaceTabId(key, bound.id);
        selectPanelAcrossCommit(key, bound.id, guardSeq);
        return;
      }
    }
    const id = opts?.terminalId
      ? `terminal:${opts.terminalId}`
      : `terminal:new:${Date.now()}:${++nextTerminalSeq}`;
    const trimmedCwd = opts?.cwd?.trim();
    const tab: WorkspaceTabItem = {
      id,
      kind: "terminal",
      title: opts?.title ?? t("terminal.title"),
      terminalId: opts?.terminalId,
      terminalIds: opts?.terminalId ? [opts.terminalId] : undefined,
      cwd: trimmedCwd && trimmedCwd.length > 0 ? trimmedCwd : undefined,
      profileId: opts?.profileId,
      autoCreateCommand: opts?.autoCreateCommand,
      autoCreateArgs: opts?.autoCreateArgs,
    };
    const key = wsKey();
    const anchorId = untracked(() => activeTabId());
    const existingLayout = untracked(() => getWorkspaceDockLayout(key));
    const targetGroupId =
      (anchorId ? findDockGroupIdForPanel(existingLayout?.center, anchorId) : null) ??
      findFirstDockGroupId(existingLayout?.center) ??
      2;
    const next = [...existing, tab];
    if (opts?.preserveActive && anchorId) {
      batch(() => {
        setWorkspaceTabItems(key, next);
        syncDockLayout(key, next, anchorId);
      });
      return;
    }
    const guardSeq = armPromotingTabGuard(key, id);
    batch(() => {
      setWorkspaceTabItems(key, next);
      setActiveWorkspaceTabId(key, id);
      if (splitPlacement) {
        setWorkspaceDockLayout(
          key,
          splitDockLayoutTree(existingLayout, existing, targetGroupId, id, splitPlacement),
        );
      } else {
        syncDockLayout(key, next, id);
      }
    });
    selectPanelAcrossCommit(key, id, guardSeq);
  };

  const activeTerminalLiveCwd = (): string | undefined => {
    const current = untracked(() => activeTab());
    if (current?.kind === "terminal" && current.cwd?.trim()) {
      return current.cwd.trim();
    }
    return undefined;
  };

  const splitActiveTabSide = () => {
    const current = activeTab();
    if (!current || !dockRef) {
      toggleWorkspaceSidePane();
      return;
    }
    if (current.kind !== "terminal") {
      openTerminalTab(undefined, undefined, "right");
      return;
    }
    const id = `terminal:split:${++nextTerminalSeq}`;
    const newTab: WorkspaceTabItem = {
      id,
      kind: "terminal",
      title: t("terminal.title"),
      cwd: current.cwd?.trim() || undefined,
    };
    const key = wsKey();
    const prevTabs = untracked(() => getWorkspaceTabItems(key));
    const existingLayout = untracked(() => getWorkspaceDockLayout(key));
    const targetGroupId =
      findDockGroupIdForPanel(existingLayout?.center, current.id) ??
      findFirstDockGroupId(existingLayout?.center) ??
      2;
    batch(() => {
      setWorkspaceTabItems(key, [...prevTabs, newTab]);
      setActiveWorkspaceTabId(key, id);
      setWorkspaceDockLayout(
        key,
        splitDockLayoutTree(existingLayout, prevTabs, targetGroupId, id, "right"),
      );
    });
  };

  const splitTerminalSide = () => {
    openTerminalTab({ cwd: activeTerminalLiveCwd() }, undefined, "right");
  };

  const updateTerminalTabTitle = (tabId: string, title: string) => {
    const trimmed = title.trim();
    if (!trimmed) return;
    const key = wsKey();
    updateWorkspaceTabItems((prev) => {
      const list = prev[key] ?? [];
      let changed = false;
      const updated = list.map((item) => {
        if (item.id === tabId && item.kind === "terminal" && item.title !== trimmed) {
          changed = true;
          return { ...item, title: trimmed };
        }
        return item;
      });
      return changed ? { ...prev, [key]: updated } : prev;
    });
  };

  const updateTerminalTabCwd = (tabId: string, cwd: string | null) => {
    const nextCwd = cwd?.trim() || undefined;
    const key = wsKey();
    updateWorkspaceTabItems((prev) => {
      const list = prev[key] ?? [];
      let changed = false;
      const updated = list.map((item) => {
        if (item.id === tabId && item.kind === "terminal" && item.cwd !== nextCwd) {
          changed = true;
          return { ...item, cwd: nextCwd };
        }
        return item;
      });
      return changed ? { ...prev, [key]: updated } : prev;
    });
  };

  const updateTerminalTabProgramStatus = (
    tabId: string,
    summary: TerminalProgramStatusSummary | null,
  ) => {
    const key = wsKey();
    updateWorkspaceTabItems((prev) => {
      const list = prev[key] ?? [];
      let changed = false;
      const updated = list.map((item) => {
        if (item.id === tabId && item.kind === "terminal") {
          const prevStr = JSON.stringify(item.programStatus ?? null);
          const nextStr = JSON.stringify(summary);
          if (prevStr !== nextStr) {
            changed = true;
            return { ...item, programStatus: summary };
          }
        }
        return item;
      });
      return changed ? { ...prev, [key]: updated } : prev;
    });
  };

  const bindTerminalTabIdentity = (
    tabId: string,
    terminalId: string,
    title?: string,
    cwd?: string | null,
  ) => {
    const key = wsKey();
    updateWorkspaceTabItems((prev) => {
      const list = prev[key] ?? [];
      let changed = false;
      const updated = list.map((item) => {
        if (item.id === tabId && item.kind === "terminal") {
          const knownIds = item.terminalIds ?? (item.terminalId ? [item.terminalId] : []);
          const nextIds = knownIds.includes(terminalId) ? knownIds : [...knownIds, terminalId];
          const nextTitle = title && title.trim().length > 0 ? title : item.title;
          const nextCwd = cwd !== undefined ? cwd?.trim() || undefined : item.cwd;
          if (
            item.terminalId === terminalId &&
            item.title === nextTitle &&
            item.cwd === nextCwd &&
            nextIds === knownIds
          ) {
            return item;
          }
          changed = true;
          return { ...item, terminalId, terminalIds: nextIds, title: nextTitle, cwd: nextCwd };
        }
        return item;
      });
      return changed ? { ...prev, [key]: updated } : prev;
    });
  };

  const openBrowserTab = (url?: string, profileId = "default") => {
    pushOrFocusTab({
      id: `browser:${profileId}:${Date.now()}`,
      kind: "browser",
      title: t("browser.title"),
      browserUrl: url ?? "about:blank",
      profileId,
    });
  };

  const openUtilityTab = (
    kind: "diff" | "branches" | "forge" | "scripts" | "workflows",
    title: string,
  ) => {
    pushOrFocusTab({
      id: `${kind}:${props.workspace.workspaceId}`,
      kind,
      title,
    });
  };

  const openSubagentTab = (parentAgentId: string, item: SubagentTrackItem) => {
    if (item.kind === "child_agent") {
      pushOrFocusTab({
        id: `agent:${item.id}`,
        kind: "agent",
        title: item.title ?? item.id,
        agentId: item.id,
      });
    } else {
      pushOrFocusTab({
        id: `subagent:${parentAgentId}:${item.id}`,
        kind: "subagent",
        title: item.title ?? t("composerTracks.subagentsTitle"),
        parentAgentId,
        subagentId: item.id,
      });
    }
  };

  const handleForkAgent = (event: ForkResultEvent) => {
    if (!event.forkedAgentId) return;
    pushOrFocusTab({
      id: `agent:${event.forkedAgentId}`,
      kind: "agent",
      title: event.title ?? t("shell.dock.agentTab"),
      agentId: event.forkedAgentId,
    });
  };

  const pinEditorTab = (tabId: string) => {
    const key = wsKey();
    updateWorkspaceTabItems((prev) => {
      const list = prev[key] ?? [];
      let changed = false;
      const updated = list.map((item) => {
        if (item.id === tabId && item.kind === "editor" && item.pinned === false) {
          changed = true;
          return { ...item, pinned: true };
        }
        return item;
      });
      return changed ? { ...prev, [key]: updated } : prev;
    });
  };

  const openPluginPanel = (
    panel: PluginPanelContribution,
    opts?: {
      location?: PluginPanelLocation;
      filePath?: string | null;
      rawParams?: unknown;
      titleOverride?: string;
    },
  ) => {
    const ws = props.workspace;
    const key = wsKey();
    const location: PluginPanelLocation =
      opts?.location ??
      (panel.locations.includes("workspace") ? "workspace" : panel.locations[0] ?? "workspace");

    if (location === "explorer") {
      setSelectedExplorerPluginPanel(key, { pluginId: panel.pluginId, panelId: panel.id });
      openWorkspaceSidePaneTab("plugin");
      return;
    }

    const paramsObj =
      opts?.rawParams && typeof opts.rawParams === "object" && !Array.isArray(opts.rawParams)
        ? (opts.rawParams as Record<string, unknown>)
        : {};
    const identityKey = resolvePluginPanelIdentity(panel, ws.hostId, paramsObj);
    const tabId = opts?.filePath
      ? `plugin:${identityKey}:file:${opts.filePath}`
      : `plugin:${identityKey}`;
    const resolvedTitle =
      opts?.titleOverride ??
      resolvePluginTitle(
        panel.title,
        {
          hostId: ws.hostId,
          params: paramsObj,
          t: (k, p) => translatePlugin(panel.pluginId, k, p),
        },
        panel.id,
      );

    pushOrFocusTab({
      id: tabId,
      kind: "plugin",
      title: resolvedTitle,
      pluginId: panel.pluginId,
      pluginPanelId: panel.id,
      filePath: opts?.filePath ?? null,
      rawParams: opts?.rawParams,
    });
  };

  effect(() => {
    const req = pendingPluginPanelOpenRequest();
    if (!req) return;
    const panel = findPluginPanel(req.pluginId, req.panelId);
    queueMicrotask(() => {
      if (disposed) return;
      if (panel) {
        const rawLocation =
          req.params && typeof req.params.location === "string"
            ? (req.params.location as PluginPanelLocation)
            : undefined;
        const filePath =
          req.params && typeof req.params.filePath === "string" ? req.params.filePath : undefined;
        openPluginPanel(panel, { location: rawLocation, filePath, rawParams: req.params });
      }
      clearPluginPanelOpenRequest(req.seq);
    });
  });

  const openEditorTab = (
    relPath?: string | null,
    options?: { line?: number; column?: number; preview?: boolean },
  ) => {
    const wsId = props.workspace.workspaceId;
    const norm = relPath
      ? relPath.trim().replace(/\\/g, "/").replace(/^(?:\.\/)+/, "").replace(/^\/+/, "")
      : "";
    if (!norm) {
      const existingEditor = untracked(() => currentTabs().find((item) => item.kind === "editor"));
      if (existingEditor) {
        pushOrFocusTab(existingEditor);
        return;
      }
      pushOrFocusTab({
        id: "editor",
        kind: "editor",
        title: t("shell.dock.editorTab"),
        filePath: null,
        pinned: true,
      });
      return;
    }

    const takeoverPanel = resolveFileTakeoverPanel(norm);
    if (takeoverPanel) {
      openPluginPanel(takeoverPanel, {
        location: takeoverPanel.locations.includes("file") ? "file" : "workspace",
        filePath: norm,
        rawParams: { filePath: norm },
        titleOverride: fileBasename(norm),
      });
      return;
    }

    if (options?.line !== undefined || options?.column !== undefined) {
      setEditorJumpTarget(wsId, {
        path: norm,
        line: options?.line,
        column: options?.column,
        preview: options?.preview,
        nonce: ++nextEditorJumpNonce,
      });
    }

    const key = wsKey();
    const tabId = `file:${norm}`;
    const existing = untracked(() => currentTabs());
    const found = existing.find((item) => item.id === tabId);
    if (found) {
      if (options?.preview === false && found.kind === "editor" && found.pinned === false) {
        pinEditorTab(tabId);
      }
      const guardSeq = armPromotingTabGuard(key, found.id);
      batch(() => {
        setActiveWorkspaceTabId(key, found.id);
        syncDockLayout(key, existing, found.id);
      });
      selectPanelAcrossCommit(key, found.id, guardSeq);
      return;
    }

    const isPreview = options?.preview === true;
    const nextTab: WorkspaceTabItem = {
      id: tabId,
      kind: "editor",
      title: fileBasename(norm),
      filePath: norm,
      pinned: !isPreview,
    };

    if (isPreview) {
      const previewTab = existing.find(
        (item): item is Extract<WorkspaceTabItem, { kind: "editor" }> =>
          item.kind === "editor" && Boolean(item.filePath) && item.pinned === false,
      );
      if (previewTab && previewTab.filePath) {
        const oldPath = previewTab.filePath;
        const replaced = replaceWorkspaceTabInPlaceState(
          {
            tabs: existing,
            layout: untracked(() => getWorkspaceDockLayout(key)),
            activeId: untracked(() => activeTabId()),
          },
          previewTab.id,
          nextTab,
        );
        const guardSeq = armPromotingTabGuard(key, nextTab.id);
        batch(() => {
          setWorkspaceTabItems(key, replaced.tabs);
          setActiveWorkspaceTabId(key, nextTab.id);
          setWorkspaceDockLayout(key, replaced.layout);
        });
        const oldJump = getEditorJumpTarget(wsId);
        if (oldJump?.path && oldJump.path.trim().replace(/\\/g, "/").replace(/^(?:\.\/)+/, "").replace(/^\/+/, "") === oldPath) {
          setEditorJumpTarget(wsId, null);
        }
        if (!getEditorDirtyPaths(wsId).includes(oldPath)) {
          clearPreservedEditorDraft(wsId, oldPath);
          setEditorDirty(wsId, oldPath, false);
        }
        selectPanelAcrossCommit(key, nextTab.id, guardSeq);
        return;
      }
    }

    pushOrFocusTab(nextTab);
  };

  const triggerArchiveWorkspace = async (ws: DirectoryWorkspaceView) => {
    if (!props.onArchiveWorkspace || disposed) return;
    if (restoreWatchersTimer !== null) {
      clearTimeout(restoreWatchersTimer);
      restoreWatchersTimer = null;
    }
    suspendingHandlesForArchive.set(true);
    if (ws.kind === "worktree") {
      closeTabsMatching((tab) => tab.kind === "terminal");
      let api: HostApi | null = null;
      try {
        api = HostRuntime.getApi(ws.hostId);
        const terms = await api.listTerminals(null, ws.workspaceId);
        for (const term of terms) {
          if (term.alive) {
            await api.killTerminal(term.terminalId).catch(() => {});
          }
        }
      } catch {
        // Best-effort cleanup before Windows worktree removal.
      } finally {
        api?.dispose();
      }
    }
    await new Promise((resolve) => setTimeout(resolve, 120));
    if (disposed) return;
    props.onArchiveWorkspace(ws);
    restoreWatchersTimer = setTimeout(() => {
      restoreWatchersTimer = null;
      if (!disposed) {
        suspendingHandlesForArchive.set(false);
      }
    }, 5_000);
  };

  const gitHeader = createWorkspaceGitHeaderController({
    workspace: () => props.workspace,
    resolveServerId,
    isDisposed: () => disposed,
    isSuspendedForArchive: () => suspendingHandlesForArchive(),
    openUtilityTab,
    archiveWorkspace: props.onArchiveWorkspace
      ? (ws) => {
          void triggerArchiveWorkspace(ws);
        }
      : undefined,
  });

  const handoff = createWorkspaceHandoffCoordinator({
    workspace: () => props.workspace,
    wsKey,
    isDisposed: () => disposed,
    currentTabs,
    activeTab,
    composers,
    nextDraftTabId,
    pushOrFocusTab,
    selectDockPanel: (panelId) => dockRef?.selectPanel(panelId),
  });

  const reloadAgentById = async (agentId: string) => {
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(props.workspace.hostId);
      setShellStatusBanner(t("workspace.tabs.toasts.reloadingAgent"));
      await api.rawRpc({ type: "refresh_agent_request", agentId }, false, 10_000);
      setShellStatusBanner(t("workspace.tabs.toasts.reloadedAgent"));
    } catch (err) {
      setShellStatusBanner(
        `${t("workspace.tabs.toasts.failedToReloadAgent")}: ${String(err)}`,
      );
    } finally {
      api?.dispose();
    }
  };

  const archiveAgentById = async (agentId: string): Promise<boolean> => {
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(props.workspace.hostId);
      const tab = currentTabs().find(
        (item): item is Extract<WorkspaceTabItem, { kind: "agent" }> =>
          item.kind === "agent" && item.agentId === agentId,
      );
      await api.rawRpc({ type: "archive_agent_request", agentId }, false, 10_000);
      recordArchivedAgent({
        id: agentId,
        hostId: props.workspace.hostId,
        workspaceId: props.workspace.workspaceId,
        title: tab?.title ?? null,
        provider: tab?.providerId ?? "pi",
        archivedAt: new Date().toISOString(),
      });
      return true;
    } catch (err) {
      const msg = String(err).toLowerCase();
      if (msg.includes("already archived") || msg.includes("not found")) {
        return true;
      }
      setShellStatusBanner(String(err));
      return false;
    } finally {
      api?.dispose();
    }
  };

  const submitTabRename = async (nextTitle: string) => {
    const target = renamingTab();
    if (!target) return;
    const key = wsKey();
    const tab = getWorkspaceTabItems(key).find((item) => item.id === target.id);
    if (!tab) return;
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(props.workspace.hostId);
      if (tab.kind === "agent") {
        await api.rawRpc(
          { type: "update_agent_request", agentId: tab.agentId, title: nextTitle },
          false,
          10_000,
        );
      } else if (tab.kind === "terminal" && tab.terminalId) {
        await api.renameTerminal(tab.terminalId, nextTitle);
      }
      updateWorkspaceTabItems((prev) => ({
        ...prev,
        [key]: (prev[key] ?? []).map((item) =>
          item.id === target.id ? { ...item, title: nextTitle } : item,
        ),
      }));
    } finally {
      api?.dispose();
    }
  };

  const refreshActiveDiffSnapshot = () => {
    if (suspendingHandlesForArchive()) return;
    const ws = props.workspace;
    const wsId = ws.workspaceId;
    const cmpKey = getActiveDiffCompareKey(wsId);
    const server = resolveServerId();
    const override = getDiffCompareOverride(wsId);
    let diffApi: HostApi | null = null;
    try {
      diffApi = HostRuntime.getApi(ws.hostId);
      const diffApiRef = diffApi;
      void diffApiRef
        .checkoutDiffGet(ws.cwd, {
          mode: override?.mode ?? "working_tree",
        })
        .then((snap) => {
          if (!disposed) {
            setGitDiff(server, ws.cwd, snap, cmpKey);
            activeCompareKey.set(cmpKey);
          }
        })
        .catch(() => {})
        .finally(() => diffApiRef.dispose());
    } catch {
      diffApi?.dispose();
    }
    void gitHeader.refreshHeaderGitStatus(true);
  };

  const activeDraftTabId = (): string => {
    const cur = activeTab();
    if (cur && cur.kind === "draft") return cur.id;
    const firstDraft = currentTabs().find((item) => item.kind === "draft");
    return firstDraft?.id ?? "draft";
  };

  // Register workspace-scoped `mod+s` editor save command.
  const prevEditorSaveCandidate = commandBus.getCommand(COMMAND_IDS.editorSave);
  const prevEditorSaveCommand =
    prevEditorSaveCandidate && !workspaceEditorSaveDefs.has(prevEditorSaveCandidate)
      ? prevEditorSaveCandidate
      : undefined;
  const workspaceEditorSaveDef = {
    id: COMMAND_IDS.editorSave,
    label: () => t("shellShortcuts.editorSave"),
    shortcut: "mod+s",
    when: GLOBAL_NON_OVERLAY_WHEN,
    keyOptions: { when: "always" as const, overFocused: true },
    disabled: () => disposed || getEditorDirtyPaths(props.workspace.workspaceId).length === 0,
    run: async () => {
      if (disposed) return;
      await requestActiveEditorSave();
    },
  };
  workspaceEditorSaveDefs.add(workspaceEditorSaveDef);
  const unregisterWorkspaceEditorSave = commandBus.registerCommand(workspaceEditorSaveDef);

  cleanup(() => {
    disposed = true;
    workspaceEditorSaveDefs.delete(workspaceEditorSaveDef);
    clearPromotingTabGuard();
    detachNewTabOverlay();
    if (newTabMenuTimer !== null) {
      clearTimeout(newTabMenuTimer);
      newTabMenuTimer = null;
    }
    if (restoreWatchersTimer !== null) {
      clearTimeout(restoreWatchersTimer);
      restoreWatchersTimer = null;
    }
    const ownsEditorSave =
      commandBus.getCommand(COMMAND_IDS.editorSave) === workspaceEditorSaveDef;
    unregisterWorkspaceEditorSave();
    if (ownsEditorSave && prevEditorSaveCommand) {
      commandBus.registerCommand(prevEditorSaveCommand);
    }
    commandBus.setContextFlag("editor", false);
    commandBus.setContextFlag("diff", false);
    clearActiveSideDockRefIf(localSideDockRef);
    localSideDockRef = null;
    props.onDockRefChange?.(null, null);
  });

  // Apply explicit initial route target only when identity or target changes.
  effect(() => {
    const key = wsIdentity();
    const ws = untracked(() => props.workspace);
    const explicitAgent = props.initialAgentId ?? null;
    const explicitKind = props.initialTabKind;
    const explicitTerminalId = props.initialTerminalId;
    const explicitKey = `${key}|agent:${explicitAgent ?? ""}|term:${explicitTerminalId ?? ""}|kind:${explicitKind ?? ""}`;
    if (explicitKey === lastAppliedExplicitRouteKey) {
      return;
    }
    lastAppliedExplicitRouteKey = explicitKey;

    queueMicrotask(() => {
      if (disposed) return;
      if (explicitAgent) {
        const existing = untracked(() => getWorkspaceTabItems(key));
        const tabId = `agent:${explicitAgent}`;
        const guardSeq = armPromotingTabGuard(key, tabId);
        batch(() => {
          if (!existing.some((tItem) => tItem.id === tabId)) {
            const next: WorkspaceTabItem[] = [
              ...existing,
              {
                id: tabId,
                kind: "agent",
                title: ws.title ?? ws.displayName,
                providerId: props.initialProvider ?? "pi",
                modelId: props.initialModel,
                thinkingId: props.initialThinking,
                agentId: explicitAgent,
              },
            ];
            setWorkspaceTabItems(key, next);
            setActiveWorkspaceTabId(key, tabId);
            syncDockLayout(key, next, tabId);
          } else {
            setActiveWorkspaceTabId(key, tabId);
            syncDockLayout(key, existing, tabId);
          }
        });
        selectPanelAcrossCommit(key, tabId, guardSeq);
      } else if (explicitTerminalId) {
        openTerminalTab({ terminalId: explicitTerminalId });
      } else if (explicitKind === "terminal") {
        const existing = untracked(() => getWorkspaceTabItems(key));
        if (existing.length === 0) {
          openTerminalTab();
        }
      }
    });
  });

  attachWorkspaceRealtimeSync({
    workspace: () => props.workspace,
    wsIdentity,
    initialAgentId: () => props.initialAgentId,
    initialTerminalId: () => props.initialTerminalId,
    initialTabKind: () => props.initialTabKind,
    isDisposed: () => disposed,
    isSuspendedForArchive: () => suspendingHandlesForArchive(),
    resolveServerId,
    activeTab,
    composers,
    setLoadingAgents: (loading) => loadingAgents.set(loading),
    setTerminalProfiles: (profiles) => terminalProfiles.set(profiles),
    setActiveCompareKey: (k) => activeCompareKey.set(k),
    updateAgentMeta: (updater) => agentMetaById.update(updater),
    syncDockLayout,
    armPromotingTabGuard,
    selectPanelAcrossCommit,
    openTerminalTab,
    refreshHeaderGitStatus: gitHeader.refreshHeaderGitStatus,
  });

  const paneCtx: WorkspacePaneRendererContext = {
    workspace: () => props.workspace,
    wsKey,
    isDisposed: () => disposed,
    isSuspendedForArchive: () => suspendingHandlesForArchive(),
    resolveServerId,
    isHostRemote,
    activeCompareKey,
    currentTabs,
    agentMetaById,
    registerComposer: (tabId, handle) => {
      composers.update((previous) => new Map(previous).set(`${wsKey()}:${tabId}`, handle));
    },
    pushOrFocusTab,
    closeTab,
    replaceTabInPlace,
    nextDraftTabId,
    archiveAgentById,
    openArchivedAgentTab,
    openSubagentTab,
    onForkAgent: handleForkAgent,
    openPluginPanel,
    openEditorTab,
    pinEditorTab,
    openTerminalTab,
    bindTerminalTabIdentity,
    updateTerminalTabTitle,
    updateTerminalTabCwd,
    updateTerminalTabProgramStatus,
    openBrowserTab,
    openUtilityTab,
    nextDiffFocusNonce: () => ++nextDiffFocusNonce,
    targetReviewAgentId: handoff.targetReviewAgentId,
    activeDraftTabId,
    reviewAgentTargets: handoff.reviewAgentTargets,
    refreshActiveDiffSnapshot,
    refreshHeaderGitStatus: gitHeader.refreshHeaderGitStatus,
    handleDirectSendReview: handoff.handleDirectSendReview,
    handleDiffSendToComposer: handoff.handleDiffSendToComposer,
    handleLoadDiffEntryOnDemand: handoff.handleLoadDiffEntryOnDemand,
    handleBrowserAnnotateElement: handoff.handleBrowserAnnotateElement,
    handleBrowserScreenshotCaptured: handoff.handleBrowserScreenshotCaptured,
    injectPathMentionToComposer: handoff.injectPathMentionToComposer,
  };

  return (
    <View
      testID="workspace-screen-root"
      ref={(el) => {
        rootRef = el;
      }}
      class="relative min-h-0 flex-1 bg-background"
    >
      <ResizablePanelGroup
        testID="workspace-screen-split"
        axis="horizontal"
        class="min-h-0 flex-1 bg-background"
      >
        {/* Main Workspace Column */}
        <ResizablePanel minSize={400} class="min-h-0 flex-1 bg-background">
          <View testID="workspace-main-column" class="min-h-0 flex-1 bg-background">
            {() =>
              !props.focusMode ? (
                <WorkspaceHeaderBar
                  workspace={props.workspace}
                  sidebarOpen={props.sidebarOpen}
                  onToggleSidebar={props.onToggleSidebar}
                  onNewWorkspace={props.onNewWorkspace}
                  onOpenArchivedAgent={openArchivedAgentTab}
                  onOpenUtilityTab={openUtilityTab}
                  onOpenPluginPanel={openPluginPanel}
                  onOpenInNewWindow={props.onOpenInNewWindow}
                  onArchiveWorkspace={
                    props.onArchiveWorkspace
                      ? (ws) => {
                          void triggerArchiveWorkspace(ws);
                        }
                      : undefined
                  }
                  onOpenBrowserTab={(url) => openBrowserTab(url)}
                  onOpenSidePaneTab={openWorkspaceSidePaneTab}
                  onOpenEditorTab={openEditorTab}
                  onOpenTerminalTab={() => openTerminalTab()}
                  canUseNativePathActions={handoff.canUseWorkspaceNativePathActions}
                  onRunNativePathAction={handoff.runWorkspaceNativePathAction}
                  gitStatus={gitHeader.gitStatus}
                  gitActions={gitHeader.headerGitActions}
                  pendingGitActionId={gitHeader.pendingGitActionId}
                />
              ) : null
            }

            {/* Main Workspace DockArea (split, reorder, zoom, keep-alive, drag-out pop-out) */}
            <View class="min-h-0 flex-1 bg-background">
              {() =>
                showEmptyFocusExitBar() ? (
                  <View
                    class="h-9 shrink-0 flex-row items-center border-b border-border bg-surface-0 px-2"
                    style={
                      desktopAvailable
                        ? { paddingLeft: Math.max(8, titleBar().left) }
                        : undefined
                    }
                  >
                    <IconButton
                      testID="focus-mode-exit-btn"
                      icon="x"
                      size="sm"
                      variant="ghost"
                      accessibilityLabel={t("workspace.tabs.actions.exitFocusMode")}
                      onPress={() => setFocusMode(false)}
                    />
                  </View>
                ) : null
              }
              <View class="relative min-h-0 flex-1">
                {() =>
                  showLoadingEmptyOverlay() ? (
                    <View class="absolute inset-0 z-10 flex-1 items-center justify-center gap-2 bg-background">
                      <Spinner size="md" />
                      <Text class="text-xs text-muted-foreground">
                        {t("ui.pending")}
                      </Text>
                    </View>
                  ) : null
                }
                <DockArea
                  testID="workspace-dock-area"
                  compact={platform.desktop ? false : undefined}
                  class="min-h-0 flex-1 bg-background"
                  tabBarClass="min-h-9 flex-row items-center gap-0.5 border-b border-border bg-surface-0 px-1.5"
                  tabClass="min-w-0 flex-row items-center rounded-md border border-transparent p-0 focus-visible:ring-2 focus-visible:ring-ring"
                  layout={currentDockLayout()}
                  ref={(ref) => {
                    dockRef = ref;
                    props.onDockRefChange?.(ref, {
                      splitActiveSide: splitActiveTabSide,
                      splitTerminalSide,
                      openTerminal: () => openTerminalTab({ cwd: activeTerminalLiveCwd() }),
                      showNewTabMenu: () => {
                        if (newTabMenuTimer !== null) clearTimeout(newTabMenuTimer);
                        newTabMenuTimer = setTimeout(() => {
                          newTabMenuTimer = null;
                          if (!disposed) openNewTabMenu();
                        }, 180);
                      },
                      newAgent: () => createNewAgentTab(),
                      openBrowser: () => openBrowserTab(),
                      openEditor: openEditorTab,
                      openDiff: () => openUtilityTab("diff", t("shell.dock.diffTab")),
                      closeTab: () => closeTab(activeTabId()),
                      reopenTab: reopenClosedTab,
                      selectTab: (index, relative) => {
                        clearPromotingTabGuard();
                        const tabs = currentTabs();
                        if (!tabs.length) return;
                        const current = tabs.findIndex((tab) => tab.id === activeTabId());
                        const selected =
                          tabs[relative ? (current + index + tabs.length) % tabs.length : index];
                        if (selected) {
                          setTabsForCurrent(tabs, selected.id);
                          dockRef?.selectPanel(selected.id);
                        }
                      },
                      activeComposer: () => composers().get(`${wsKey()}:${activeTabId()}`),
                      tabCount: () => currentTabs().length,
                      hasClosedTab: () => getClosedWorkspaceTabs(wsKey()).length > 0,
                    });
                  }}
                  onLayoutChange={({ layout }) => {
                    const key = wsKey();
                    const tabs = untracked(() => getWorkspaceTabItems(key));
                    setWorkspaceDockLayout(
                      key,
                      applyWorkspaceDockLayoutEvent(promotingTabGuard, key, tabs, layout),
                    );
                  }}
                  onPanelActiveChange={({ panel, active }) => {
                    if (active) {
                      const key = wsKey();
                      const verdict = resolveWorkspacePanelActiveEvent(
                        promotingTabGuard,
                        key,
                        panel,
                      );
                      if (!verdict.accept) {
                        if (verdict.reselectTargetId) {
                          dockRef?.selectPanel(verdict.reselectTargetId);
                        }
                        return;
                      }
                      if (verdict.clearGuard) {
                        clearPromotingTabGuard();
                      }
                      setActiveWorkspaceTabId(key, panel);
                    }
                  }}
                  onPanelRemove={({ panel }) => closeTab(panel)}
                  onPanelDropOutside={({ panel, screenPoint }) => {
                    const tab = currentTabs().find((item) => item.id === panel);
                    const ws = props.workspace;
                    const targetRoute: AppRoute =
                      tab?.kind === "agent"
                        ? {
                            kind: "agent",
                            hostId: ws.hostId,
                            workspaceId: ws.workspaceId,
                            agentId: tab.agentId,
                          }
                        : tab?.kind === "terminal"
                          ? {
                              kind: "terminal",
                              hostId: ws.hostId,
                              workspaceId: ws.workspaceId,
                              terminalId: tab.terminalId,
                            }
                          : {
                              kind: "workspace",
                              hostId: ws.hostId,
                              workspaceId: ws.workspaceId,
                            };
                    props.onOpenInNewWindow?.(
                      targetRoute,
                      screenPoint ? { origin: screenPoint } : { defaultPosition: "center" },
                    );
                  }}
                  renderTabBarPrefix={() => (
                    <View class="flex-row items-center">
                      {() =>
                        props.focusMode ? (
                          <View
                            testID="workspace-focus-prefix"
                            class="mr-1 flex-row items-center justify-center border-r border-border pr-1"
                            style={
                              desktopAvailable
                                ? { paddingLeft: Math.max(8, titleBar().left) }
                                : undefined
                            }
                          >
                            <IconButton
                              testID="focus-mode-exit-btn"
                              icon="x"
                              size="sm"
                              variant="ghost"
                              accessibilityLabel={t("workspace.tabs.actions.exitFocusMode")}
                              onPress={() => setFocusMode(false)}
                            />
                          </View>
                        ) : null
                      }
                    </View>
                  )}
                  renderTab={({ panel, active }) => {
                    const tabs = untracked(() => currentTabs());
                    const tabIndex = tabs.findIndex((item) => item.id === panel);
                    const tab = tabIndex >= 0 ? tabs[tabIndex] : undefined;
                    if (!tab) return <View />;
                    const liveTab = () =>
                      currentTabs().find((item) => item.id === panel) ?? tab;
                    const terminalTabCwd = () => {
                      const cur = liveTab();
                      return cur.kind === "terminal" ? (cur.cwd?.trim() ?? "") : "";
                    };
                    const terminalTabStatus = () => {
                      const cur = liveTab();
                      return cur.kind === "terminal" ? (cur.programStatus ?? null) : null;
                    };
                    const terminalTabTooltip = () => {
                      const parts: string[] = [];
                      const ps = terminalTabStatus();
                      if (ps) {
                        const blockedLabel = ps.blockedKind
                          ? formatBlockedKindLabel(ps.blockedKind)
                          : null;
                        const statusText = formatProgramStatusTooltip(ps, blockedLabel);
                        if (statusText) parts.push(statusText);
                      }
                      const cwdText = terminalTabCwd();
                      if (cwdText) parts.push(t("terminal.cwdTooltip", { cwd: cwdText }));
                      return parts.join("\n");
                    };
                    const tabCount = () => currentTabs().length;
                    const canRename = tab.kind === "agent" || tab.kind === "terminal";
                    let lastFileTabPressAt = 0;
                    return (
                      <ContextMenu
                        testID={`workspace-tab-context-menu-${tab.id}`}
                        trigger={
                          <View
                            testID={`workspace-tab-${tab.id}`}
                            tooltip={
                              tab.kind === "terminal" ? (
                                <Tooltip placement="bottom" disabled={!terminalTabTooltip()}>
                                  {() => terminalTabTooltip()}
                                </Tooltip>
                              ) : undefined
                            }
                            onAuxClick={(e) => {
                              if (e.button === "middle") {
                                closeTab(tab.id);
                              }
                            }}
                            onPress={() => {
                              const key = wsKey();
                              const curActive = untracked(() => activeTabId());
                              if (curActive !== tab.id) {
                                const guardSeq = armPromotingTabGuard(key, tab.id);
                                batch(() => {
                                  setActiveWorkspaceTabId(key, tab.id);
                                  syncDockLayout(key, untracked(() => currentTabs()), tab.id);
                                });
                                selectPanelAcrossCommit(key, tab.id, guardSeq);
                                if (tab.kind === "editor" && tab.filePath) {
                                  lastFileTabPressAt = Date.now();
                                }
                                return;
                              }
                              if (tab.kind === "editor" && tab.filePath) {
                                const now = Date.now();
                                if (now - lastFileTabPressAt <= 420) {
                                  pinEditorTab(tab.id);
                                }
                                lastFileTabPressAt = now;
                              }
                            }}
                            class={`relative h-7 min-w-14 shrink flex-row items-center gap-1 overflow-hidden rounded-md px-2 ${
                              tabCount() >= 5 ? "max-w-[136px]" : "max-w-40"
                            } ${
                              active
                                ? "bg-surface-2 text-foreground"
                                : "bg-transparent text-muted-foreground hover:bg-surface-hover"
                            }`}
                          >
                            <View class="min-w-0 flex-1 flex-row items-center gap-1.5">
                              {() => renderWorkspaceTabIcon(liveTab())}
                              <Text
                                class={`min-w-0 flex-1 truncate text-xs ${(() => {
                                  const cur = liveTab();
                                  return cur.kind === "editor" && cur.pinned === false
                                    ? "italic "
                                    : "";
                                })()}${
                                  active ? "font-medium text-foreground" : "text-muted-foreground"
                                }`}
                              >
                                {() => liveTab().title}
                              </Text>
                              {() => {
                                const ps = terminalTabStatus();
                                if (!ps) return null;
                                const blocked = ps.blockedKind ?? null;
                                const blockedText = blocked
                                  ? formatBlockedKindLabel(blocked)
                                  : null;
                                const progress = typeof ps.progress === "number" ? ps.progress : null;
                                if (!blocked && progress === null) return null;
                                const blockedA11y =
                                  blocked && blockedText
                                    ? (formatProgramStatusTooltip(ps, blockedText) ??
                                      t("terminal.programStatus.blockedA11y", {
                                        reason: blockedText,
                                      }))
                                    : undefined;
                                return (
                                  <View class="shrink-0 flex-row items-center gap-1">
                                    {blocked ? (
                                      <View
                                        testID={`workspace-terminal-tab-blocked-${tab.id}`}
                                        accessibilityLabel={blockedA11y}
                                      >
                                        <Icon
                                          name={blockedKindIcon(blocked)}
                                          size="xs"
                                          tone="warning"
                                        />
                                      </View>
                                    ) : null}
                                    {progress !== null ? (
                                      <Text
                                        testID={`workspace-terminal-tab-progress-${tab.id}`}
                                        class="text-xs font-medium tabular-nums text-muted-foreground"
                                      >
                                        {t("terminal.programStatus.progressLabel", { progress })}
                                      </Text>
                                    ) : null}
                                  </View>
                                );
                              }}
                              {() =>
                                tab.kind === "editor" &&
                                (tab.filePath
                                  ? getEditorDirtyPaths(props.workspace.workspaceId).includes(tab.filePath)
                                  : getEditorDirtyPaths(props.workspace.workspaceId).length > 0) ? (
                                  <Text
                                    testID={
                                      tab.filePath
                                        ? `workspace-editor-dirty-dot-${tab.filePath}`
                                        : "workspace-editor-dirty-dot"
                                    }
                                    class="shrink-0 text-xs leading-none text-primary"
                                  >
                                    ●
                                  </Text>
                                ) : null
                              }
                            </View>
                            {() => {
                              const ps = terminalTabStatus();
                              const progress =
                                ps && typeof ps.progress === "number" ? ps.progress : null;
                              if (progress === null) return null;
                              return (
                                <View
                                  testID={`workspace-terminal-tab-progress-bar-${tab.id}`}
                                  class={
                                    ps?.blockedKind
                                      ? "absolute bottom-0 left-0 h-0.5 bg-warning"
                                      : "absolute bottom-0 left-0 h-0.5 bg-primary"
                                  }
                                  style={{
                                    width: `${progress}%`,
                                    transitionDuration: reduceMotion()
                                      ? motionReducedDuration.instant
                                      : motionDuration.fast,
                                  }}
                                />
                              );
                            }}
                            <IconButton
                              testID={`workspace-tab-close-${tab.id}`}
                              icon="x"
                              size="sm"
                              variant="ghost"
                              class="size-[18px] shrink-0 rounded-sm"
                              accessibilityLabel={`${t("shell.dock.closeTab")} ${liveTab().title}`}
                              onPress={() => closeTab(tab.id)}
                            />
                          </View>
                        }
                      >
                        {tab.kind === "agent" ? (
                          <>
                            <MenuItem
                              testID={`tab-menu-copy-resume-${tab.id}`}
                              icon="copy"
                              onSelect={() => {
                                const cmd = `paseo agent resume ${tab.agentId}`;
                                void Clipboard.writeText(cmd).catch(() => {});
                                setShellStatusBanner(
                                  t("workspace.tabs.toasts.resumeCommandCopiedLabel"),
                                );
                              }}
                            >
                              {t("workspace.tabs.menu.copyResumeCommand")}
                            </MenuItem>
                            <MenuItem
                              testID={`tab-menu-copy-agent-id-${tab.id}`}
                              icon="copy"
                              onSelect={() => {
                                void Clipboard.writeText(tab.agentId).catch(() => {});
                                setShellStatusBanner(
                                  t("workspace.tabs.toasts.agentIdCopiedLabel"),
                                );
                              }}
                            >
                              {t("workspace.tabs.menu.copyAgentId")}
                            </MenuItem>
                            <MenuItem
                              testID={`tab-menu-reload-agent-${tab.id}`}
                              icon="rotate-cw"
                              onSelect={() => void reloadAgentById(tab.agentId)}
                            >
                              {t("workspace.tabs.menu.reloadAgent")}
                            </MenuItem>
                          </>
                        ) : null}
                        {tab.kind === "terminal" && tab.terminalId ? (
                          <MenuItem
                            testID={`tab-menu-copy-terminal-id-${tab.id}`}
                            icon="copy"
                            onSelect={() => {
                              if (!tab.terminalId) return;
                              void Clipboard.writeText(tab.terminalId).catch(() => {});
                              setShellStatusBanner(
                                t("workspace.tabs.toasts.terminalIdCopiedLabel"),
                              );
                            }}
                          >
                            {t("workspace.tabs.menu.copyTerminalId")}
                          </MenuItem>
                        ) : null}
                        {canRename ? (
                          <MenuItem
                            testID={`tab-menu-rename-${tab.id}`}
                            icon="pencil"
                            onSelect={() =>
                              renamingTab.set({
                                id: tab.id,
                                kind: tab.kind as "agent" | "terminal",
                                currentTitle: tab.title,
                              })
                            }
                          >
                            {t("workspace.tabs.menu.rename")}
                          </MenuItem>
                        ) : null}
                        {tab.kind === "agent" || (tab.kind === "terminal" && tab.terminalId) || canRename ? (
                          <MenuSeparator />
                        ) : null}
                        <MenuItem
                          testID={`tab-menu-close-left-${tab.id}`}
                          icon="arrow-left-to-line"
                          disabled={(() => {
                            const idx = currentTabs().findIndex((item) => item.id === panel);
                            return idx <= 0;
                          })()}
                          onSelect={() => {
                            const idx = currentTabs().findIndex((item) => item.id === panel);
                            if (idx > 0) closeTabsMatching((_, i) => i < idx);
                          }}
                        >
                          {t("workspace.tabs.menu.closeLeft")}
                        </MenuItem>
                        <MenuItem
                          testID={`tab-menu-close-right-${tab.id}`}
                          icon="arrow-right-to-line"
                          disabled={(() => {
                            const list = currentTabs();
                            const idx = list.findIndex((item) => item.id === panel);
                            return idx < 0 || idx >= list.length - 1;
                          })()}
                          onSelect={() => {
                            const idx = currentTabs().findIndex((item) => item.id === panel);
                            if (idx >= 0) closeTabsMatching((_, i) => i > idx);
                          }}
                        >
                          {t("workspace.tabs.menu.closeRight")}
                        </MenuItem>
                        <MenuItem
                          testID={`tab-menu-close-others-${tab.id}`}
                          icon="copy-x"
                          disabled={tabCount() <= 1}
                          onSelect={() => closeTabsMatching((item) => item.id !== tab.id)}
                        >
                          {t("workspace.tabs.menu.closeOthers")}
                        </MenuItem>
                        <MenuSeparator />
                        <MenuItem
                          testID={`tab-menu-close-${tab.id}`}
                          icon="x"
                          onSelect={() => closeTab(tab.id)}
                        >
                          {t("workspace.tabs.menu.close")}
                        </MenuItem>
                      </ContextMenu>
                    );
                  }}
                  renderToolbar={() => (
                    <View
                      class="min-w-0 flex-row items-center justify-between gap-1 px-1"
                      style={{ flexGrow: 1, flexShrink: 0, flexBasis: "auto" }}
                    >
                      <View
                        ref={(el) => {
                          newTabAnchorRef = el;
                        }}
                        class="size-7 items-center justify-center"
                      >
                        <IconButton
                          testID="workspace-new-tab-btn"
                          icon="plus"
                          size="sm"
                          variant="ghost"
                          hasPopup
                          accessibilityLabel={t("workspaceHeader.newTab")}
                          class="size-7 rounded-md"
                          onPress={() => {
                            if (newTabMenuOpen()) closeNewTabMenu(true);
                            else openNewTabMenu();
                          }}
                        />
                      </View>
                      <Menu
                        testID="workspace-tab-more-menu"
                        align="end"
                        trigger={
                          <View
                            testID="workspace-tab-more-btn"
                            role="button"
                            focusable
                            accessibilityLabel={t("workspaceHeader.moreActions")}
                            class="size-7 items-center justify-center rounded-md hover:bg-surface-hover"
                          >
                            <Icon name="more-horizontal" size="sm" tone="muted-foreground" />
                          </View>
                        }
                      >
                        <MenuItem
                          testID="workspace-tab-more-split-right"
                          icon="columns-2"
                          shortcut={workspaceShortcutLabel(COMMAND_IDS.dockSplitSide, "mod+\\")}
                          onSelect={() => splitActiveTabSide()}
                        >
                          {t("workspace.tabs.actions.splitRight")}
                        </MenuItem>
                        <MenuItem
                          testID="workspace-tab-more-split-down"
                          icon="rows-2"
                          shortcut={workspaceShortcutLabel(COMMAND_IDS.dockToggleBottom)}
                          onSelect={() =>
                            openTerminalTab({ cwd: activeTerminalLiveCwd() }, undefined, "bottom")
                          }
                        >
                          {t("workspace.tabs.actions.splitDown")}
                        </MenuItem>
                        <MenuItem icon="maximize" onSelect={() => dockRef?.toggleZoom()}>
                          {t("shell.menu.toggleZoom")}
                        </MenuItem>
                      </Menu>
                    </View>
                  )}
                  renderPanel={({ id }) => {
                    if (id === "explorer:files") {
                      const ws = props.workspace;
                      if (suspendingHandlesForArchive()) {
                        return (
                          <View class="flex-1 items-center justify-center p-4">
                            <Spinner size="sm" />
                          </View>
                        );
                      }
                      return (
                        <ExplorerSidebar
                          hostId={ws.hostId}
                          serverId={resolveServerId()}
                          cwd={ws.cwd}
                          workspaceId={ws.workspaceId}
                          hideModeTabs
                          onOpenFile={(evt) => openEditorTab(evt.path, { preview: !evt.pinned })}
                          onAddToChat={({ path }) => handoff.injectPathMentionToComposer(path)}
                          onOpenDiff={(evt) => {
                            setDiffFocusTarget(ws.workspaceId, {
                              path: evt.path,
                              section: mapChangeSectionToDiffSection(evt.section),
                              nonce: ++nextDiffFocusNonce,
                            });
                            openUtilityTab("diff", t("shell.dock.diffTab"));
                          }}
                        />
                      );
                    }
                    const tab = untracked(() => currentTabs().find((item) => item.id === id));
                    if (!tab) return <View />;
                    return renderWorkspaceMainTabBody(paneCtx, tab);
                  }}
                  renderEmpty={() => (
                    <View class="flex-1 items-center justify-center gap-3 p-6">
                      <Text class="text-sm font-medium text-foreground">
                        {props.workspace.title ?? props.workspace.displayName}
                      </Text>
                      <Text class="text-xs text-muted-foreground">
                        {props.workspace.cwd}
                      </Text>
                      <View class="flex-row items-center gap-2 pt-1">
                        <Button
                          testID="workspace-empty-new-agent-btn"
                          variant="primary"
                          size="sm"
                          onPress={() => void createNewAgentTab()}
                        >
                          {t("workspaceHeader.startAgent")}
                        </Button>
                        <Button
                          testID="workspace-empty-new-terminal-btn"
                          variant="outline"
                          size="sm"
                          onPress={() => openTerminalTab()}
                        >
                          {t("workspaceHeader.tabTerminal")}
                        </Button>
                      </View>
                      <ArchivedAgentsLauncherList
                        hostId={props.workspace.hostId}
                        workspaceId={props.workspace.workspaceId}
                        onSelectAgent={openArchivedAgentTab}
                      />
                    </View>
                  )}
                />
              </View>
            </View>
          </View>
        </ResizablePanel>

        {/* Collapsible Resizable Right Side Pane */}
        <ResizablePanel
          testID="workspace-side-pane"
          size={sidePaneSize()}
          minSize={260}
          maxSize={640}
          fixed
          visible={workspaceSidePaneOpen() && !props.focusMode}
          onResize={({ size }) => setSidePaneSize(size)}
          class="min-h-0 bg-background"
        >
          <View testID="side-pane-header-bar" class="min-h-0 flex-1">
            <DockArea
              ref={(r) => {
                localSideDockRef = r;
                setActiveSideDockRef(r);
              }}
              testID="workspace-side-pane-dock"
              class="min-h-0 flex-1 bg-background"
              tabBarClass="min-h-9 flex-row items-center gap-0.5 border-b border-border bg-surface-0 px-1.5"
              tabClass="flex-row items-center rounded-md border border-transparent p-0 focus-visible:ring-2 focus-visible:ring-ring"
              layout={sideDockLayout()}
              panels={SIDE_PANE_TAB_IDS.map((id) => ({
                id,
                closable: false,
                zoomable: true,
              }))}
              renderPanel={({ id }) => renderWorkspaceSidePanePanel(paneCtx, id as SidePaneTabKind)}
              renderTab={({ panel, active }) => (
                <View
                  testID={`side-pane-tab-${panel}`}
                  class={`h-7 flex-row items-center gap-1.5 rounded-md px-2 ${
                    active ? "bg-surface-2" : "bg-transparent hover:bg-surface-hover"
                  }`}
                >
                  <Icon
                    name={sidePaneTabIcon(panel as SidePaneTabKind)}
                    size="xs"
                    tone={active ? "foreground" : "muted-foreground"}
                  />
                  <Text
                    class={`text-xs ${
                      active ? "font-medium text-foreground" : "text-muted-foreground"
                    }`}
                  >
                    {sidePaneTabLabel(panel as SidePaneTabKind)}
                  </Text>
                </View>
              )}
              renderToolbar={() => (
                <View
                  desktop={desktopAvailable ? { windowDrag: true } : undefined}
                  style={desktopAvailable ? { paddingRight: titleBar().right } : undefined}
                >
                  <Menu
                    testID="side-pane-add-btn"
                    trigger={
                      <View
                        accessibilityLabel={t("workspaceHeader.newTab")}
                        class="size-7 items-center justify-center rounded-md hover:bg-accent/60"
                      >
                        <Icon name="plus" size="sm" tone="muted-foreground" />
                      </View>
                    }
                  >
                    <MenuItem icon="file-diff" onSelect={() => openWorkspaceSidePaneTab("changes")}>
                      {sidePaneTabLabel("changes")}
                    </MenuItem>
                    <MenuItem
                      icon="terminal"
                      shortcut={formatShortcutLabel("mod+j")}
                      onSelect={() => openTerminalTab({ cwd: activeTerminalLiveCwd() })}
                    >
                      {t("terminal.title")}
                    </MenuItem>
                    <MenuItem
                      icon="file-diff"
                      shortcut={formatShortcutLabel("mod+shift+g")}
                      onSelect={() => openUtilityTab("diff", t("shell.dock.diffTab"))}
                    >
                      {t("shell.dock.diffTab")}
                    </MenuItem>
                    <MenuItem
                      icon="square-pen"
                      shortcut={formatShortcutLabel("mod+shift+a")}
                      onSelect={() => openDraftAgentTab()}
                    >
                      {t("shell.dock.newAgentTab")}
                    </MenuItem>
                    {terminalProfiles().length > 0 ? <MenuSeparator /> : null}
                    {terminalProfiles().map((profile) => (
                      <MenuItem
                        icon="terminal"
                        onSelect={() =>
                          openTerminalTab({
                            profileId: profile.id,
                            title: profile.label,
                            cwd: activeTerminalLiveCwd(),
                          })
                        }
                      >
                        {profile.label}
                      </MenuItem>
                    ))}
                    <MenuSeparator />
                    {SIDE_PANE_TAB_IDS.filter(
                      (tab) => tab !== "changes" && tab !== "terminal" && tab !== "agent",
                    ).map((tab) => (
                      <MenuItem
                        icon={sidePaneTabIcon(tab)}
                        onSelect={() => openWorkspaceSidePaneTab(tab)}
                      >
                        {sidePaneTabLabel(tab)}
                      </MenuItem>
                    ))}
                    {() => {
                      const explorerPanels = listPluginPanels("explorer");
                      if (explorerPanels.length === 0) return null;
                      return (
                        <>
                          <MenuSeparator />
                          {explorerPanels.map((panel) => (
                            <MenuItem
                              testID={`side-pane-add-plugin-${panel.pluginId}-${panel.id}`}
                              icon={panel.icon ?? "blocks"}
                              onSelect={() => openPluginPanel(panel, { location: "explorer" })}
                            >
                              {resolvePluginTitle(
                                panel.title,
                                {
                                  hostId: props.workspace.hostId,
                                  params: {},
                                  t: (k, p) => translatePlugin(panel.pluginId, k, p),
                                },
                                panel.id,
                              )}
                            </MenuItem>
                          ))}
                        </>
                      );
                    }}
                  </Menu>
                </View>
              )}
              onLayoutChange={({ layout }) => {
                batch(() => {
                  persistSideDockLayout(layout, wsKey());
                  const activePanel = getActiveSideDockPanel(layout.center);
                  if (activePanel) setSidePaneTab(activePanel, wsKey());
                });
              }}
              onPanelActiveChange={({ panel, active }) => {
                if (active) setSidePaneTab(panel as SidePaneTabKind, wsKey());
              }}
            />
          </View>
        </ResizablePanel>
      </ResizablePanelGroup>

      <WorkspaceTabRenameModal
        renamingTab={renamingTab()}
        onClose={() => renamingTab.set(null)}
        onSubmit={submitTabRename}
      />

      {() =>
        newTabMenuOpen() ? (
          <>
            <View
              testID="workspace-new-tab-menu-backdrop"
              class="absolute inset-0 z-40"
              onPress={() => closeNewTabMenu(false)}
            />
            <WorkspaceNewTabMenu
              pos={newTabMenuPos()}
              archivedPage={newTabArchivedPage()}
              onArchivedPageChange={(next) => newTabArchivedPage.set(next)}
              menuRef={(el) => {
                menuSurfaceRef = el;
                if (el && !disposed && newTabMenuOpen()) {
                  queueMicrotask(() => {
                    if (!disposed && newTabMenuOpen() && menuSurfaceRef === el) {
                      el.focus();
                    }
                  });
                }
              }}
              onDismiss={(restoreFocus) => closeNewTabMenu(restoreFocus)}
              hostId={props.workspace.hostId}
              workspaceId={props.workspace.workspaceId}
              hasClosedTab={currentClosedTabs().length > 0}
              profiles={terminalProfiles()}
              onNewAgent={(provider) => void createNewAgentTab(provider)}
              onOpenTerminal={(opts) =>
                openTerminalTab({
                  ...opts,
                  cwd: activeTerminalLiveCwd(),
                })
              }
              onOpenDiff={() => openUtilityTab("diff", t("shell.dock.diffTab"))}
              onOpenBrowser={() => openBrowserTab()}
              onReopenClosedTab={() => reopenClosedTab()}
              onOpenArchivedAgent={openArchivedAgentTab}
              onEditProfiles={() => navigate({ kind: "settings", section: "terminals" })}
            />
          </>
        ) : null
      }
    </View>
  );
}

import {
  cleanup,
  colorScheme,
  computed,
  effect,
  locale,
  platform,
  setColorScheme,
  signal,
  Text,
  View,
  type JSX,
  type Point,
} from "nsh";
import { FileDialog, Window } from "nsh/desktop";
import { setLocale, t } from "nsh/i18n";
import { HostRuntime, type HostApi } from "lyrel-native";
import {
  COMMAND_IDS,
  commandBus,
  GLOBAL_NON_OVERLAY_WHEN,
} from "../actions";
import {
  currentRoute,
  formatDeepLink,
  formatRoutePath,
  formatRouteTitle,
  isMultiWindowSupported,
  navigate,
  windowIdForRoute,
  type AppRoute,
} from "../router";
import {
  applyDiffStreamEvent,
  bumpPanelCounter,
  computePaneEdgeInsets,
  dockLayout,
  getDiffCompareOverride,
  getGitDiff,
  lastPopOutNotice,
  nextPopOutPlacement,
  panelCounter,
  setCommandCenterOpen,
  setDiffCompareOverride,
  setDockLayout,
  setGitDiff,
  setLastPopOutNotice,
  setMobilePanel,
  setShellStatusBanner,
  setShowHostBadges,
  setSidebarSortMode,
  setZoomedPanel,
  shellStatusBanner,
  showHostBadges,
  sidebarOpen,
  toggleSidebar,
  zoomedPanel,
} from "../store";
import {
  Badge,
  Button,
  DockArea,
  Icon,
  IconButton,
  StatusPill,
  Surface,
  TitleBar,
  type DockAreaRef,
  type DockPanel,
  type DockTab,
} from "../ui";
import { AddProjectDialog, NewWorkspaceDialog, type SubagentTrackItem } from "../composer";
import { BrowserTabPane, isRemoteHostUrl } from "../browser";
import { SchedulesPage } from "../automation/schedules";
import { WorkspaceScriptsPanel } from "../automation/scripts";
import { DiffReviewPanel } from "../diff";
import { BranchSwitcher, EditorPanel } from "../editor";
import { ExplorerSidebar } from "../explorer";
import { ChangeRequestPanel, type ForgeViewDiffTarget } from "../forge";
import { findPluginPanel, PluginPanelHost, PluginScreenHost } from "../plugins";
import { hydrateUsagePrefs, UsageModal } from "../usage";
import { DesktopRealtimeVoiceHost, voiceSessionStore } from "../voice";
import {
  createHostApiWorkflowClient,
  createWorkflowStore,
  WorkflowsPanel,
} from "../automation/workflows";
import { AgentSessionPane, SubagentTimelinePane } from "./AgentSessionPane";
import { CommandCenter } from "./CommandCenter";
import {
  findWorkspaceByIds,
  hostsMirror,
  projectsMirror,
  refreshDirectoryMirror,
  workspacesMirror,
  type DirectoryWorkspaceView,
} from "./directory_state";
import { Sidebar } from "./Sidebar";
import { TerminalPane } from "./TerminalPane";
import {
  ArchivedWorkspacesDialog,
  runSafeArchiveWorkspaceFlow,
} from "./WorkspaceArchiveFlow";
import { WorkspaceView } from "./WorkspaceView";

export interface AppShellProps {
  /** Render the Settings view inside the shell center. */
  renderSettings: () => JSX.Element;
  /** Render the UI Gallery debug view inside the shell center. */
  renderGallery: () => JSX.Element;
  /** Opens a route inside a new desktop "land-on" window (called when `isMultiWindowSupported()`). */
  onOpenWindowRoute: (route: AppRoute, placement?: { origin?: Point; defaultPosition?: "center" }) => void;
  /** Optional window label for secondary land-on windows. */
  windowRoute?: AppRoute;
}

function panelTitle(panelId: string): string {
  if (panelId === "sidebar") return t("shell.sidebar.title");
  if (panelId === "explorer") return t("explorer.title");
  if (panelId === "overview") return t("shell.dock.homeTab");
  if (panelId === "side-pane") return t("shell.dock.sideTab");
  if (panelId === "inspector") return t("shell.dock.inspectorTab");
  if (panelId === "activity") return t("shell.dock.consoleTab");
  if (panelId.startsWith("subagent:")) {
    return t("composerTracks.subagentsTitle");
  }
  if (panelId.startsWith("agent:")) {
    return t("shell.dock.agentTab");
  }
  if (panelId.startsWith("terminal:")) {
    return t("terminal.title");
  }
  if (panelId.startsWith("editor:")) {
    return t("shell.dock.editorTab");
  }
  if (panelId.startsWith("diff:")) {
    return t("shell.dock.diffTab");
  }
  if (panelId.startsWith("branches:")) {
    return t("shell.dock.branchesTab");
  }
  if (panelId.startsWith("forge:")) {
    return t("shell.dock.forgeTab");
  }
  if (panelId.startsWith("browser:")) {
    return t("browser.title");
  }
  if (panelId.startsWith("scripts:")) {
    return t("scripts.toggleButton");
  }
  if (panelId.startsWith("workflows:")) {
    return t("workflows.panel.title");
  }
  if (panelId.startsWith("plugin:")) {
    const parts = panelId.slice(7).split(":");
    const pid = safeDecodeSegment(parts[0] ?? "");
    const subId = safeDecodeSegment(parts[1] ?? "");
    const found = findPluginPanel(pid, subId);
    if (found && typeof found.title === "string") return found.title;
    return subId || pid || panelId;
  }
  if (panelId.startsWith("ws:")) {
    const rest = panelId.slice(3);
    const sep = rest.indexOf(":");
    if (sep > 0) {
      const ws = findWorkspaceByIds(rest.slice(0, sep), rest.slice(sep + 1));
      if (ws) return ws.title ?? ws.displayName;
    }
    return t("shell.dock.workspaceTab");
  }
  return panelId;
}

/**
 * Shared command registration for the single domain command bus.
 * Every button, native app `Menu`, `ContextMenu`, `Command` Center item, and
 * `keymap` shortcut calls through these exact IDs.
 */
export function registerShellCommands(deps: {
  dockRef: () => DockAreaRef | null;
  openWindowRoute: (route: AppRoute) => void;
}): () => void {
  const stops: Array<() => void> = [];

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.commandCenterOpen,
      label: () => t("shell.menu.commandCenter"),
      group: () => t("shell.commandCenter.groupNavigation"),
      shortcut: "mod+k",
      when: "!terminal && !browser_guest",
      run: () => setCommandCenterOpen(true),
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.sidebarToggle,
      label: () => t("shell.menu.toggleSidebar"),
      group: () => t("shell.commandCenter.groupLayout"),
      shortcut: "mod+b",
      when: GLOBAL_NON_OVERLAY_WHEN,
      run: () => {
        const ref = deps.dockRef();
        if (ref) {
          ref.toggleDock("left");
        } else {
          toggleSidebar();
        }
      },
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.sidebarToggleHostBadges,
      label: () => t("shell.menu.toggleHostBadges"),
      group: () => t("shell.commandCenter.groupLayout"),
      checked: () => showHostBadges(),
      run: () => setShowHostBadges(!showHostBadges()),
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.sidebarSortLastPrompt,
      label: () => t("shell.menu.sortLastPrompt"),
      group: () => t("shell.commandCenter.groupWorkspace"),
      run: () => setSidebarSortMode("lastPrompt"),
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.sidebarSortUpdated,
      label: () => t("shell.menu.sortUpdated"),
      group: () => t("shell.commandCenter.groupWorkspace"),
      run: () => setSidebarSortMode("updatedAt"),
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.workspaceScriptsToggle,
      label: () => t("scripts.title"),
      group: () => t("shell.commandCenter.groupWorkspace"),
      when: GLOBAL_NON_OVERLAY_WHEN,
      run: () => {
        const ref = deps.dockRef();
        const r = currentRoute();
        const host =
          r.kind === "workspace" || r.kind === "agent" || r.kind === "terminal"
            ? r.hostId
            : (hostsMirror().find((h) => h.state === "connected")?.hostId ?? "");
        const wsId =
          r.kind === "workspace" || r.kind === "agent" || r.kind === "terminal"
            ? (r.workspaceId ?? "")
            : (workspacesMirror()[0]?.workspaceId ?? "");
        if (!host || !wsId) return;
        ref?.addPanel(`scripts:${host}:${wsId}`, "center");
      },
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.explorerToggle,
      label: () => t("explorer.title"),
      group: () => t("shell.commandCenter.groupLayout"),
      when: GLOBAL_NON_OVERLAY_WHEN,
      run: () => {
        const ref = deps.dockRef();
        if (!ref) return;
        ref.addPanel("explorer", "left");
      },
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.explorerPopOutSidePane,
      label: () => t("explorer.popOutSidePane"),
      group: () => t("shell.commandCenter.groupLayout"),
      when: GLOBAL_NON_OVERLAY_WHEN,
      run: () => {
        const ref = deps.dockRef();
        if (!ref) return;
        const layout = dockLayout();
        const targetGroup =
          layout.center.type === "tabs"
            ? (layout.center.id ?? 2)
            : (layout.center.children[0]?.id ?? 2);
        ref.splitAt(targetGroup, "explorer", "right");
      },
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.workflowsOpen,
      label: () => t("workflows.panel.openPanel"),
      group: () => t("shell.commandCenter.groupWorkspace"),
      when: GLOBAL_NON_OVERLAY_WHEN,
      run: () => {
        const ref = deps.dockRef();
        const r = currentRoute();
        const host =
          r.kind === "workspace" || r.kind === "agent" || r.kind === "terminal"
            ? r.hostId
            : (hostsMirror().find((h) => h.state === "connected")?.hostId ?? "");
        const wsId =
          r.kind === "workspace" || r.kind === "agent" || r.kind === "terminal"
            ? (r.workspaceId ?? "")
            : "";
        if (!host || !ref) return;
        ref.addPanel(`workflows:${host}:${wsId}`, "center");
      },
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.dockSplitSide,
      label: () => t("shell.menu.splitSidePane"),
      group: () => t("shell.commandCenter.groupLayout"),
      shortcut: "mod+\\",
      when: GLOBAL_NON_OVERLAY_WHEN,
      run: () => {
        const ref = deps.dockRef();
        if (ref) {
          const layout = dockLayout();
          const targetGroup =
            layout.center.type === "tabs"
              ? (layout.center.id ?? 2)
              : (layout.center.children[0]?.id ?? 2);
          ref.splitAt(targetGroup, "side-pane", "right");
        }
      },
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.terminalNewTab,
      label: () => t("terminal.openTab"),
      group: () => t("shell.commandCenter.groupWorkspace"),
      when: GLOBAL_NON_OVERLAY_WHEN,
      run: () => {
        const ref = deps.dockRef();
        const r = currentRoute();
        const host =
          r.kind === "workspace" || r.kind === "agent" || r.kind === "terminal"
            ? r.hostId
            : (hostsMirror().find((h) => h.state === "connected")?.hostId ?? "");
        const wsId =
          r.kind === "workspace" || r.kind === "agent" || r.kind === "terminal"
            ? (r.workspaceId ?? "")
            : "";
        if (!host) return;
        const panelId = `terminal:${host}:${wsId}:tab-${Date.now()}`;
        ref?.addPanel(panelId, "center");
      },
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.terminalNewSidePane,
      label: () => t("terminal.openSidePane"),
      group: () => t("shell.commandCenter.groupLayout"),
      when: GLOBAL_NON_OVERLAY_WHEN,
      run: () => {
        const ref = deps.dockRef();
        const r = currentRoute();
        const host =
          r.kind === "workspace" || r.kind === "agent" || r.kind === "terminal"
            ? r.hostId
            : (hostsMirror().find((h) => h.state === "connected")?.hostId ?? "");
        const wsId =
          r.kind === "workspace" || r.kind === "agent" || r.kind === "terminal"
            ? (r.workspaceId ?? "")
            : "";
        if (!host || !ref) return;
        const panelId = `terminal:${host}:${wsId}:side-${Date.now()}`;
        const layout = dockLayout();
        const targetGroup =
          layout.center.type === "tabs"
            ? (layout.center.id ?? 2)
            : (layout.center.children[0]?.id ?? 2);
        ref.splitAt(targetGroup, panelId, "right");
      },
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.browserNewTab,
      label: () => t("browser.openTab"),
      group: () => t("shell.commandCenter.groupWorkspace"),
      when: GLOBAL_NON_OVERLAY_WHEN,
      run: () => {
        const ref = deps.dockRef();
        const r = currentRoute();
        const host =
          r.kind === "workspace" || r.kind === "agent" || r.kind === "terminal"
            ? r.hostId
            : (hostsMirror().find((h) => h.state === "connected")?.hostId ?? "");
        const wsId =
          r.kind === "workspace" || r.kind === "agent" || r.kind === "terminal"
            ? (r.workspaceId ?? "")
            : "";
        const panelId = encodeBrowserPanelId(host, wsId, "default");
        browserPanelMetaByPanel.set({
          ...browserPanelMetaByPanel(),
          [panelId]: { hostId: host, workspaceId: wsId, profileId: "default" },
        });
        ref?.addPanel(panelId, "center");
      },
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.dockToggleZoom,
      label: () => t("shell.menu.toggleZoom"),
      group: () => t("shell.commandCenter.groupLayout"),
      shortcut: "mod+shift+z",
      when: GLOBAL_NON_OVERLAY_WHEN,
      run: () => {
        const ref = deps.dockRef();
        if (ref) ref.toggleZoom();
      },
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.dockToggleLeft,
      label: () => t("shell.dock.toggleLeftDock"),
      group: () => t("shell.commandCenter.groupLayout"),
      run: () => deps.dockRef()?.toggleDock("left"),
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.dockToggleRight,
      label: () => t("shell.dock.toggleRightDock"),
      group: () => t("shell.commandCenter.groupLayout"),
      run: () => deps.dockRef()?.toggleDock("right"),
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.dockToggleBottom,
      label: () => t("shell.dock.toggleBottomDock"),
      group: () => t("shell.commandCenter.groupLayout"),
      run: () => deps.dockRef()?.toggleDock("bottom"),
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.windowNew,
      label: () => t("shell.menu.newWindow"),
      group: () => t("shell.commandCenter.groupWindow"),
      shortcut: "mod+shift+n",
      when: GLOBAL_NON_OVERLAY_WHEN,
      disabled: () => !isMultiWindowSupported(),
      showInPalette: isMultiWindowSupported(),
      run: () => {
        if (!isMultiWindowSupported()) return;
        deps.openWindowRoute(currentRoute());
      },
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.windowOpenRoute,
      label: () => t("shell.commandCenter.openInNewWindow"),
      group: () => t("shell.commandCenter.groupWindow"),
      disabled: () => !isMultiWindowSupported(),
      showInPalette: false,
      run: (payload) => {
        if (!isMultiWindowSupported()) return;
        const route = (payload as AppRoute | undefined) ?? currentRoute();
        deps.openWindowRoute(route);
      },
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.workspaceOpenFolder,
      label: () => t("shell.menu.openFolder"),
      group: () => t("shell.commandCenter.groupWorkspace"),
      disabled: () => !isMultiWindowSupported(),
      showInPalette: isMultiWindowSupported(),
      run: async () => {
        if (!isMultiWindowSupported()) return;
        try {
          const picked = await FileDialog.openFolder({
            title: t("shell.sidebar.addProject"),
          });
          if (picked) {
            shellAddProjectInitialPath.set(picked);
            shellAddProjectOpen.set(true);
          }
        } catch (err) {
          setShellStatusBanner(String(err));
        }
      },
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.workspaceNew,
      label: () => t("shell.menu.newWorkspace"),
      group: () => t("shell.commandCenter.groupWorkspace"),
      shortcut: "mod+n",
      when: GLOBAL_NON_OVERLAY_WHEN,
      run: () => {
        const hasConnected = hostsMirror().some((h) => h.state === "connected");
        if (hasConnected) {
          shellNewWorkspaceOpen.set(true);
        } else {
          navigate({ kind: "settings", section: "hosts" });
        }
      },
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.navHome,
      label: () => t("shell.menu.home"),
      group: () => t("shell.commandCenter.groupNavigation"),
      run: () => navigate({ kind: "home" }),
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.navSchedules,
      label: () => t("shell.menu.schedules"),
      group: () => t("shell.commandCenter.groupNavigation"),
      keywords: () => ["schedule", "schedules", "cron", "automation"],
      run: () => {
        navigate({ kind: "schedules" });
        if (!platform.desktop) {
          setMobilePanel("workspace");
        }
      },
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.navSettings,
      label: () => t("shell.menu.settings"),
      group: () => t("shell.commandCenter.groupNavigation"),
      shortcut: "mod+,",
      when: GLOBAL_NON_OVERLAY_WHEN,
      run: () => navigate({ kind: "settings" }),
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.navGallery,
      label: () => t("shell.menu.gallery"),
      group: () => t("shell.commandCenter.groupNavigation"),
      run: () => navigate({ kind: "gallery" }),
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.themeToggle,
      label: () => t("shell.actions.themeToggle"),
      group: () => t("shell.commandCenter.groupAppearance"),
      run: () => setColorScheme(colorScheme() === "dark" ? "light" : "dark"),
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.localeToggle,
      label: () => t("shell.actions.localeToggle"),
      group: () => t("shell.commandCenter.groupAppearance"),
      run: () => setLocale(locale().toLowerCase().startsWith("zh") ? "en" : "zh-CN"),
    }),
  );

  // Async Command Center provider aggregating live Workspaces from Rust mirror.
  stops.push(
    commandBus.registerAsyncProvider("workspaces", async (q) => {
      const needle = q.trim().toLowerCase();
      return workspacesMirror()
        .filter((ws) => {
          if (!needle) return true;
          const hay = `${ws.title ?? ""} ${ws.displayName} ${ws.hostLabel}`.toLowerCase();
          return hay.includes(needle);
        })
        .slice(0, 12)
        .map((ws) => ({
          id: `open-ws:${ws.hostId}:${ws.workspaceId}`,
          label: t("shell.commandCenter.openWorkspace", {
            name: ws.title ?? ws.displayName,
          }),
          group: t("shell.commandCenter.groupWorkspace"),
          disabled: false,
          runDynamic: () => {
            navigate({
              kind: "workspace",
              hostId: ws.hostId,
              workspaceId: ws.workspaceId,
            });
          },
        }));
    }),
  );

  stops.push(commandBus.bindKeymap());

  commandBus.setBlockedListener((_rec, when) => {
    setShellStatusBanner(
      t("shell.actions.commandBlocked", { context: when ?? "guarded" }),
    );
  });

  return () => {
    for (const stop of stops) stop();
    commandBus.setBlockedListener(undefined);
  };
}

/**
 * Helper opening a desktop "land-on" window for a specific target route.
 * Uses `Window.open` strictly when `isMultiWindowSupported()` is `true`.
 */
export function openDesktopRouteWindow(
  route: AppRoute,
  renderContent: (targetRoute: AppRoute) => JSX.Element,
  placement?: { origin?: Point; defaultPosition?: "center" },
): boolean {
  if (!isMultiWindowSupported()) return false;
  const winId = windowIdForRoute(route);
  const title = formatRouteTitle(route);
  Window.open(() => renderContent(route), {
    id: winId,
    title,
    titleBar: { style: "hidden" },
    defaultSize: { width: 1080, height: 720 },
    defaultPosition: placement?.origin ?? placement?.defaultPosition ?? "center",
    restoreBounds: true,
  });
  setShellStatusBanner(t("shell.actions.windowOpened", { route: formatRoutePath(route) }));
  return true;
}

/**
 * Desktop & Desktop-Web application shell hosting custom `TitleBar`,
 * native `DockArea` layout kernel, configurable `Sidebar`, and `CommandCenter`.
 */
export function AppShell(props: AppShellProps): JSX.Element {
  let dockRef: DockAreaRef | null = null;
  void hydrateUsagePrefs();
  const disposeVoiceCallbacks = voiceSessionStore.setCallbacks({
    onOpenSpeechSettings: () => {
      void voiceSessionStore.closePanel("panel_closed");
      navigate({ kind: "settings", section: "speech" });
    },
    onOpenTimeline: ({ hostId, agentId }) => {
      if (!hostId || !agentId) return;
      navigate({ kind: "agent", hostId, agentId });
      dockRef?.addPanel(`agent:${hostId}:${agentId}`, "center");
    },
  });
  cleanup(disposeVoiceCallbacks);
  const activeRoute = () => props.windowRoute ?? currentRoute();
  const addProjectOpen = shellAddProjectOpen;
  const newWorkspaceOpen = shellNewWorkspaceOpen;
  const archivedOpen = shellArchivedOpen;
  const lastUndoArchive = signal<{ hostId: string; workspaceId: string; name: string } | null>(
    null,
  );

  const resolveActiveHostApi = (): HostApi | null => {
    const hosts = hostsMirror();
    const target =
      hosts.find((h) => h.state === "connected") ?? hosts[0] ?? null;
    if (!target) return null;
    try {
      return HostRuntime.getApi(target.hostId);
    } catch {
      return null;
    }
  };

  const activeProjectsForHost = () => {
    const hosts = hostsMirror();
    const target =
      hosts.find((h) => h.state === "connected") ?? hosts[0] ?? null;
    if (!target) return [];
    return projectsMirror().filter((p) => p.hostId === target.hostId);
  };

  const openSidePane = () => {
    if (!dockRef) return;
    const layout = dockLayout();
    const targetGroup =
      layout.center.type === "tabs"
        ? (layout.center.id ?? 2)
        : (layout.center.children[0]?.id ?? 2);
    dockRef.splitAt(targetGroup, "side-pane", "right");
  };

  const openWorkspace = (ws: DirectoryWorkspaceView) => {
    navigate({
      kind: "workspace",
      hostId: ws.hostId,
      workspaceId: ws.workspaceId,
    });
    const panelId = `ws:${ws.hostId}:${ws.workspaceId}`;
    dockRef?.addPanel(panelId, "center");
  };

  const openSubagentInSidePane = (
    hostId: string,
    parentAgentId: string,
    item: SubagentTrackItem,
  ) => {
    if (!dockRef) return;
    const panelId =
      item.kind === "child_agent"
        ? `agent:${hostId}:${item.id}`
        : `subagent:${hostId}:${parentAgentId}:${item.id}`;
    const layout = dockLayout();
    const targetGroup =
      layout.center.type === "tabs"
        ? (layout.center.id ?? 2)
        : (layout.center.children[0]?.id ?? 2);
    dockRef.splitAt(targetGroup, panelId, "right");
  };

  const parseHostWsPanel = (
    id: string,
    prefix: string,
  ): { hostId: string; workspaceId: string } => {
    const rest = id.slice(prefix.length);
    const sep = rest.indexOf(":");
    return {
      hostId: sep > 0 ? rest.slice(0, sep) : "",
      workspaceId: sep > 0 ? rest.slice(sep + 1) : rest,
    };
  };

  const resolveServerId = (hostId: string): string =>
    hostsMirror().find((item) => item.hostId === hostId)?.serverId ?? hostId;

  const rememberWorkspaceAgent = (
    hostId: string,
    workspaceId: string | undefined,
    agentId: string,
  ) => {
    if (!hostId || !workspaceId || !agentId) return;
    const key = `${hostId}:${workspaceId}`;
    if (lastAgentByWs()[key] === agentId) return;
    lastAgentByWs.set({ ...lastAgentByWs(), [key]: agentId });
  };

  const resolveComposerAgentId = (
    hostId: string,
    workspaceId: string,
  ): string | undefined => {
    const r = activeRoute();
    if (r.kind === "agent" && r.hostId === hostId && r.workspaceId === workspaceId) {
      return r.agentId;
    }
    const remembered = lastAgentByWs()[`${hostId}:${workspaceId}`];
    if (remembered) return remembered;
    // Also check currently open Dock panels for an `agent:<hostId>:<agentId>` tab.
    const layout = dockLayout();
    const visit = (node: unknown): string | undefined => {
      if (!node || typeof node !== "object") return undefined;
      const rec = node as { type?: string; tabs?: Array<{ panel?: string }>; children?: unknown[] };
      if (rec.type === "tabs" && Array.isArray(rec.tabs)) {
        for (const tab of rec.tabs) {
          const p = tab?.panel ?? "";
          if (p.startsWith(`agent:${hostId}:`)) {
            return p.slice(`agent:${hostId}:`.length);
          }
        }
      }
      if (Array.isArray(rec.children)) {
        for (const child of rec.children) {
          const found = visit(child);
          if (found) return found;
        }
      }
      return undefined;
    };
    return visit(layout.center);
  };

  const openEditorForWorkspace = (
    hostId: string,
    workspaceId: string,
    relPath?: string | null,
  ) => {
    if (!hostId || !workspaceId) return;
    if (relPath !== undefined) {
      editorOpenFileByWs.set({
        ...editorOpenFileByWs(),
        [`${hostId}:${workspaceId}`]: relPath,
      });
    }
    dockRef?.addPanel(`editor:${hostId}:${workspaceId}`, "center");
  };

  const openDiffForWorkspace = (
    hostId: string,
    workspaceId: string,
    filePath?: string | null,
  ) => {
    if (!hostId || !workspaceId) return;
    if (filePath !== undefined) {
      diffTargetFileByWs.set({
        ...diffTargetFileByWs(),
        [`${hostId}:${workspaceId}`]: filePath,
      });
    }
    dockRef?.addPanel(`diff:${hostId}:${workspaceId}`, "center");
  };

  const openBranchesForWorkspace = (
    hostId: string,
    workspaceId: string,
    splitRight = false,
  ) => {
    if (!hostId || !workspaceId) return;
    const panelId = `branches:${hostId}:${workspaceId}`;
    if (splitRight && dockRef) {
      const layout = dockLayout();
      const targetGroup =
        layout.center.type === "tabs"
          ? (layout.center.id ?? 2)
          : (layout.center.children[0]?.id ?? 2);
      dockRef.splitAt(targetGroup, panelId, "right");
    } else {
      dockRef?.addPanel(panelId, "center");
    }
  };

  const openForgeForWorkspace = (hostId: string, workspaceId: string) => {
    if (!hostId || !workspaceId) return;
    dockRef?.addPanel(`forge:${hostId}:${workspaceId}`, "center");
  };

  const openBrowserForWorkspace = (
    hostId: string,
    workspaceId: string,
    url?: string,
    profileId = "default",
  ) => {
    const safeProfile = profileId.trim() || "default";
    const panelId = encodeBrowserPanelId(hostId, workspaceId, safeProfile);
    browserPanelMetaByPanel.set({
      ...browserPanelMetaByPanel(),
      [panelId]: { hostId, workspaceId, profileId: safeProfile },
    });
    if (url) {
      browserInitialUrlByPanel.set({ ...browserInitialUrlByPanel(), [panelId]: url });
    }
    dockRef?.addPanel(panelId, "center");
  };

  const isHostRemote = (hostId: string): boolean => {
    const host = hostsMirror().find((h) => h.hostId === hostId);
    if (!host) return false;
    if (host.transport === "relay" || host.transport === "sshTunnel") return true;
    return isRemoteHostUrl(host.url);
  };

  const openWorkflowsForWorkspace = (hostId: string, workspaceId: string) => {
    if (!hostId || !workspaceId) return;
    dockRef?.addPanel(`workflows:${hostId}:${workspaceId}`, "center");
  };

  const openTerminalForWorkspace = (
    ws: DirectoryWorkspaceView,
    mode: "tab" | "side",
  ) => {
    if (!dockRef) return;
    const panelId = `terminal:${ws.hostId}:${ws.workspaceId}:${Date.now()}`;
    if (mode === "side") {
      const layout = dockLayout();
      const targetGroup =
        layout.center.type === "tabs"
          ? (layout.center.id ?? 2)
          : (layout.center.children[0]?.id ?? 2);
      dockRef.splitAt(targetGroup, panelId, "right");
    } else {
      dockRef.addPanel(panelId, "center");
    }
  };

  const openMockAgent = async (ws: DirectoryWorkspaceView) => {
    try {
      const api = HostRuntime.getApi(ws.hostId);
      const res = (await api.createAgent({
        provider: "mock",
        model: "e2e-fast-stream",
        cwd: ws.cwd,
        workspaceId: ws.workspaceId,
        title: `${ws.title ?? ws.displayName} (Mock)`,
      })) as { payload?: { agent?: { id?: string } } };
      api.dispose();
      const agentId = res?.payload?.agent?.id;
      if (!agentId) {
        setShellStatusBanner("Failed to create mock agent session: missing agent id");
        return;
      }
      rememberWorkspaceAgent(ws.hostId, ws.workspaceId, agentId);
      navigate({
        kind: "agent",
        hostId: ws.hostId,
        agentId,
        workspaceId: ws.workspaceId,
      });
      dockRef?.addPanel(`agent:${ws.hostId}:${agentId}`, "center");
    } catch (err) {
      setShellStatusBanner(String(err));
    }
  };

  const handleDropOutside = ({ panel, screenPoint }: { panel: string; screenPoint: Point | null }) => {
    const placement = nextPopOutPlacement(screenPoint);
    if (placement.mode === "centeredFallback") {
      setLastPopOutNotice(t("shell.dock.popOutFallbackNotice"));
    } else {
      setLastPopOutNotice(null);
    }
    const route: AppRoute = panel.startsWith("ws:")
      ? (() => {
          const rest = panel.slice(3);
          const sep = rest.indexOf(":");
          if (sep > 0) {
            return {
              kind: "workspace",
              hostId: rest.slice(0, sep),
              workspaceId: rest.slice(sep + 1),
            };
          }
          return currentRoute();
        })()
      : currentRoute();
    props.onOpenWindowRoute(
      route,
      placement.mode === "screenPoint"
        ? { origin: placement.origin }
        : { defaultPosition: "center" },
    );
  };

  const handleForkAgent = (
    hostId: string,
    workspaceId: string | undefined,
    event: { target: "tab" | "workspace"; forkedAgentId?: string; title?: string },
  ) => {
    const forkedId = event.forkedAgentId;
    if (!forkedId) return;
    if (event.target === "workspace") {
      void refreshDirectoryMirror();
    } else {
      rememberWorkspaceAgent(hostId, workspaceId, forkedId);
    }
    navigate({
      kind: "agent",
      hostId,
      agentId: forkedId,
      workspaceId,
    });
    dockRef?.addPanel(`agent:${hostId}:${forkedId}`, "center");
  };

  const archiveWorkspace = async (ws: DirectoryWorkspaceView) => {
    await runSafeArchiveWorkspaceFlow({
      hostId: ws.hostId,
      workspaceId: ws.workspaceId,
      workspaceName: ws.title ?? ws.displayName,
      onArchived: async () => {
        await refreshDirectoryMirror();
      },
      onNotice: ({ message, undoWorkspace }) => {
        lastUndoArchive.set(undoWorkspace ?? null);
        setShellStatusBanner(message);
      },
    });
  };

  const handleUndoLastArchive = async () => {
    const target = lastUndoArchive();
    if (!target) return;
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(target.hostId);
      await api.unarchiveWorkspace(target.workspaceId);
      lastUndoArchive.set(null);
      await refreshDirectoryMirror();
      setShellStatusBanner(t("shell.archive.undoSuccess", { name: target.name }));
    } catch (err) {
      setShellStatusBanner(String(err));
    } finally {
      api?.dispose();
    }
  };

  const renderPanel = ({ id }: DockPanel): JSX.Element => {
    if (id === "sidebar") {
      return (
        <Sidebar
          onOpenWorkspace={openWorkspace}
          onAddProject={() => {
            shellAddProjectInitialPath.set(undefined);
            addProjectOpen.set(true);
          }}
          onNewWorkspace={() => newWorkspaceOpen.set(true)}
          onOpenWorkspaceInNewWindow={(ws) =>
            props.onOpenWindowRoute({
              kind: "workspace",
              hostId: ws.hostId,
              workspaceId: ws.workspaceId,
            })
          }
          onCopyWorkspaceLink={(ws) => {
            const link = formatDeepLink({
              kind: "workspace",
              hostId: ws.hostId,
              workspaceId: ws.workspaceId,
            });
            setShellStatusBanner(`${t("shell.actions.deepLinkCopied")}: ${link}`);
          }}
          onArchiveWorkspace={(ws) => void archiveWorkspace(ws)}
          onOpenArchived={() => archivedOpen.set(true)}
        />
      );
    }

    if (id === "explorer") {
      const targetWs = () => {
        const r = activeRoute();
        return r.kind === "workspace" || r.kind === "agent" || r.kind === "terminal"
          ? (r.workspaceId ? findWorkspaceByIds(r.hostId, r.workspaceId) : undefined)
          : workspacesMirror()[0];
      };
      const targetHost = () => {
        const ws = targetWs();
        return ws
          ? hostsMirror().find((h) => h.hostId === ws.hostId)
          : hostsMirror().find((h) => h.state === "connected") ?? hostsMirror()[0];
      };
      return (
        <ExplorerSidebar
          testID="dock-panel-explorer"
          hostId={targetWs()?.hostId ?? targetHost()?.hostId ?? ""}
          serverId={targetHost()?.serverId ?? targetWs()?.hostId ?? targetHost()?.hostId ?? ""}
          workspaceId={targetWs()?.workspaceId ?? ""}
          cwd={targetWs()?.cwd ?? ""}
          mode="desktop"
          onOpenFile={({ path }) => {
            const ws = targetWs();
            if (!ws) return;
            openEditorForWorkspace(ws.hostId, ws.workspaceId, path);
          }}
          onOpenDiff={({ path }) => {
            const ws = targetWs();
            if (!ws) return;
            openDiffForWorkspace(ws.hostId, ws.workspaceId, path);
          }}
          onRequestResolveConflicts={(files) => {
            const ws = targetWs();
            if (!ws) return;
            openBranchesForWorkspace(ws.hostId, ws.workspaceId, true);
            setShellStatusBanner(
              t("explorer.changes.conflictBanner", { count: files.length }),
            );
          }}
          onPopOutSidePane={() => {
            void commandBus.execute(COMMAND_IDS.explorerPopOutSidePane, "button");
          }}
          onNotice={(msg) => setShellStatusBanner(msg)}
        />
      );
    }

    if (id === "inspector") {
      return (
        <View testID="dock-panel-inspector" class="flex-1 gap-2 p-3">
          <Text role="header" class="text-xs font-semibold text-foreground">
            {t("shell.dock.inspectorTab")}
          </Text>
          <Text class="text-xs text-muted-foreground tabular-nums">
            {t("shell.dock.panelVisitCount", { count: panelCounter(id) })}
          </Text>
          <Button
            testID="panel-state-bump-inspector"
            variant="outline"
            size="sm"
            onPress={() => bumpPanelCounter(id)}
          >
            {t("shell.dock.incrementState")}
          </Button>
        </View>
      );
    }

    if (id === "activity") {
      return (
        <View testID="dock-panel-activity" class="flex-1 gap-2 p-3">
          <Text role="header" class="text-xs font-semibold text-foreground">
            {t("shell.dock.consoleTab")}
          </Text>
          <Text class="text-xs text-muted-foreground tabular-nums">
            {t("shell.dock.panelVisitCount", { count: panelCounter(id) })}
          </Text>
          <Button
            testID="panel-state-bump-activity"
            variant="outline"
            size="sm"
            onPress={() => bumpPanelCounter(id)}
          >
            {t("shell.dock.incrementState")}
          </Button>
        </View>
      );
    }

    if (id === "side-pane") {
      return (
        <View testID="dock-panel-side-pane" class="flex-1 gap-3 p-4">
          <Text role="header" class="text-sm font-semibold text-foreground">
            {t("shell.dock.sideTab")}
          </Text>
          <Surface variant="muted" class="gap-2 p-3">
            <Text testID="panel-state-count-side-pane" class="text-xs text-muted-foreground tabular-nums">
              {t("shell.dock.panelVisitCount", { count: panelCounter(id) })}
            </Text>
            <Button
              testID="panel-state-bump-side-pane"
              variant="outline"
              size="sm"
              onPress={() => bumpPanelCounter(id)}
            >
              {t("shell.dock.incrementState")}
            </Button>
          </Surface>
        </View>
      );
    }

    if (id.startsWith("subagent:")) {
      const parts = id.slice(9).split(":");
      const hostId = parts[0] ?? "";
      const parentAgentId = parts[1] ?? "";
      const subagentId = parts.slice(2).join(":");
      return (
        <SubagentTimelinePane
          hostId={hostId}
          parentAgentId={parentAgentId}
          subagentId={subagentId}
        />
      );
    }

    if (id.startsWith("agent:")) {
      const rest = id.slice(6);
      const sep = rest.indexOf(":");
      const hostId = sep > 0 ? rest.slice(0, sep) : "";
      const agentId = sep > 0 ? rest.slice(sep + 1) : rest;
      const r = activeRoute();
      const wsId =
        r.kind === "agent" && r.hostId === hostId && r.agentId === agentId
          ? r.workspaceId
          : r.kind === "workspace" && r.hostId === hostId
            ? r.workspaceId
            : undefined;
      const ws = wsId ? findWorkspaceByIds(hostId, wsId) : undefined;
      if (wsId) rememberWorkspaceAgent(hostId, wsId, agentId);
      return (
        <AgentSessionPane
          hostId={hostId}
          agentId={agentId}
          workspaceId={wsId}
          cwd={ws?.cwd}
          onForkAgent={(event) => handleForkAgent(hostId, wsId, event)}
          onOpenSubagentDesktop={(item) => openSubagentInSidePane(hostId, agentId, item)}
          onWorkspaceLinkJump={(link) => {
            const loc = link.line
              ? `${link.path}:${link.line}${link.column ? `:${link.column}` : ""}`
              : link.path;
            setShellStatusBanner(t("timeline.linkJumped", { target: loc }));
          }}
        />
      );
    }

    if (id.startsWith("terminal:")) {
      const parts = id.slice(9).split(":");
      const hostId = parts[0] ?? "";
      const workspaceId = parts[1] ? parts[1] : undefined;
      const ws = workspaceId ? findWorkspaceByIds(hostId, workspaceId) : undefined;
      return (
        <TerminalPane
          testID={`dock-panel-${id}`}
          hostId={hostId}
          workspaceId={workspaceId}
          cwd={ws?.cwd ?? "."}
          onWorkspaceLinkJump={(link) => {
            const loc = link.line
              ? `${link.path}:${link.line}${link.column ? `:${link.column}` : ""}`
              : link.path;
            setShellStatusBanner(t("timeline.linkJumped", { target: loc }));
          }}
        />
      );
    }

    if (id.startsWith("editor:")) {
      const { hostId, workspaceId } = parseHostWsPanel(id, "editor:");
      return (
        <DockEditorPanel
          panelId={id}
          hostId={hostId}
          workspaceId={workspaceId}
          resolveServerId={resolveServerId}
        />
      );
    }

    if (id.startsWith("diff:")) {
      const { hostId, workspaceId } = parseHostWsPanel(id, "diff:");
      return (
        <DockDiffPanel
          panelId={id}
          hostId={hostId}
          workspaceId={workspaceId}
          resolveServerId={resolveServerId}
          resolveComposerAgentId={() => resolveComposerAgentId(hostId, workspaceId)}
          onActivateAgent={(agentId) => {
            rememberWorkspaceAgent(hostId, workspaceId, agentId);
            dockRef?.addPanel(`agent:${hostId}:${agentId}`, "center");
          }}
        />
      );
    }

    if (id.startsWith("branches:")) {
      const { hostId, workspaceId } = parseHostWsPanel(id, "branches:");
      return (
        <DockBranchSwitcherPanel
          panelId={id}
          hostId={hostId}
          workspaceId={workspaceId}
          resolveServerId={resolveServerId}
          onOpenFile={(relPath) => openEditorForWorkspace(hostId, workspaceId, relPath)}
        />
      );
    }

    if (id.startsWith("forge:")) {
      const { hostId, workspaceId } = parseHostWsPanel(id, "forge:");
      return (
        <DockForgePanel
          panelId={id}
          hostId={hostId}
          workspaceId={workspaceId}
          resolveServerId={resolveServerId}
          onViewDiff={(target: ForgeViewDiffTarget) => {
            setDiffCompareOverride(workspaceId, {
              mode: "range",
              base: target.baseRef ?? undefined,
              head: target.headSha ?? target.headRef ?? undefined,
            });
            openDiffForWorkspace(hostId, workspaceId, null);
            setShellStatusBanner(
              t("explorer.changes.diffPreviewOpened", { path: target.reference }),
            );
          }}
        />
      );
    }

    if (id.startsWith("browser:")) {
      const { hostId, workspaceId, profileId: initialProfileId } = parseBrowserPanelId(id);
      const routeKey = hostId && workspaceId ? `${hostId}:${workspaceId}` : "default";
      return (
        <BrowserTabPane
          testID={`dock-panel-${id}`}
          tabId={id}
          hostId={hostId}
          workspaceId={workspaceId}
          routeKey={routeKey}
          initialProfileId={initialProfileId}
          initialUrl={browserInitialUrlByPanel()[id] ?? "about:blank"}
          isRemoteHost={isHostRemote(hostId)}
          onOpenNewTab={({ url, profileId }) =>
            openBrowserForWorkspace(hostId, workspaceId, url, profileId)
          }
        />
      );
    }

    if (id.startsWith("scripts:")) {
      const { hostId, workspaceId } = parseHostWsPanel(id, "scripts:");
      const ws = findWorkspaceByIds(hostId, workspaceId);
      return (
        <WorkspaceScriptsPanel
          testID={`dock-panel-${id}`}
          hostId={hostId}
          workspaceId={workspaceId}
          workspaceTitle={ws?.title ?? ws?.displayName}
        />
      );
    }

    if (id.startsWith("workflows:")) {
      const { hostId, workspaceId } = parseHostWsPanel(id, "workflows:");
      return (
        <DockWorkflowsPanel
          panelId={id}
          hostId={hostId}
          workspaceId={workspaceId}
        />
      );
    }

    if (id.startsWith("plugin:")) {
      const parts = id.slice(7).split(":");
      const pluginId = safeDecodeSegment(parts[0] ?? "");
      const subPanelId = safeDecodeSegment(parts[1] ?? "");
      const tabId = safeDecodeSegment(parts.slice(2).join(":") || "default");
      return (
        <PluginPanelHost
          testID={`dock-panel-${id}`}
          pluginId={pluginId}
          panelId={subPanelId}
          tabId={tabId}
        />
      );
    }

    if (id.startsWith("ws:")) {
      const rest = id.slice(3);
      const sep = rest.indexOf(":");
      const hostId = sep > 0 ? rest.slice(0, sep) : "";
      const workspaceId = sep > 0 ? rest.slice(sep + 1) : rest;
      return (
        <WorkspaceView
          panelId={id}
          workspace={findWorkspaceByIds(hostId, workspaceId)}
          onOpenSidePane={openSidePane}
          onOpenMockAgent={(ws) => void openMockAgent(ws)}
          onOpenTerminal={openTerminalForWorkspace}
          onOpenEditor={(ws) => openEditorForWorkspace(ws.hostId, ws.workspaceId)}
          onOpenDiff={(ws) => openDiffForWorkspace(ws.hostId, ws.workspaceId)}
          onOpenBranches={(ws) => openBranchesForWorkspace(ws.hostId, ws.workspaceId)}
          onOpenForge={(ws) => openForgeForWorkspace(ws.hostId, ws.workspaceId)}
          onOpenBrowser={(ws) => openBrowserForWorkspace(ws.hostId, ws.workspaceId)}
          onOpenScripts={(ws) =>
            dockRef?.addPanel(`scripts:${ws.hostId}:${ws.workspaceId}`, "center")
          }
          onOpenWorkflows={(ws) => openWorkflowsForWorkspace(ws.hostId, ws.workspaceId)}
          onOpenInNewWindow={(route) => props.onOpenWindowRoute(route)}
          onCopyDeepLink={(link) =>
            setShellStatusBanner(`${t("shell.actions.deepLinkCopied")}: ${link}`)
          }
        />
      );
    }

    // Primary overview panel follows route (home/workspace/agent/terminal).
    const r = activeRoute();
    if (r.kind === "terminal") {
      const ws = r.workspaceId ? findWorkspaceByIds(r.hostId, r.workspaceId) : undefined;
      return (
        <TerminalPane
          hostId={r.hostId}
          workspaceId={r.workspaceId}
          initialTerminalId={r.terminalId}
          cwd={ws?.cwd ?? "."}
          onWorkspaceLinkJump={(link) => {
            const loc = link.line
              ? `${link.path}:${link.line}${link.column ? `:${link.column}` : ""}`
              : link.path;
            setShellStatusBanner(t("timeline.linkJumped", { target: loc }));
          }}
        />
      );
    }
    if (r.kind === "agent") {
      const ws = r.workspaceId ? findWorkspaceByIds(r.hostId, r.workspaceId) : undefined;
      return (
        <AgentSessionPane
          hostId={r.hostId}
          agentId={r.agentId}
          workspaceId={r.workspaceId}
          cwd={ws?.cwd}
          onForkAgent={(event) => handleForkAgent(r.hostId, r.workspaceId, event)}
          onOpenSubagentDesktop={(item) => openSubagentInSidePane(r.hostId, r.agentId, item)}
          onWorkspaceLinkJump={(link) => {
            const loc = link.line
              ? `${link.path}:${link.line}${link.column ? `:${link.column}` : ""}`
              : link.path;
            setShellStatusBanner(t("timeline.linkJumped", { target: loc }));
          }}
        />
      );
    }
    const activeWs =
      r.kind === "workspace" ? findWorkspaceByIds(r.hostId, r.workspaceId) : null;
    return (
      <WorkspaceView
        panelId={id}
        workspace={activeWs}
        onOpenSidePane={openSidePane}
        onOpenMockAgent={(ws) => void openMockAgent(ws)}
        onOpenTerminal={openTerminalForWorkspace}
        onOpenEditor={(ws) => openEditorForWorkspace(ws.hostId, ws.workspaceId)}
        onOpenDiff={(ws) => openDiffForWorkspace(ws.hostId, ws.workspaceId)}
        onOpenBranches={(ws) => openBranchesForWorkspace(ws.hostId, ws.workspaceId)}
        onOpenForge={(ws) => openForgeForWorkspace(ws.hostId, ws.workspaceId)}
        onOpenBrowser={(ws) => openBrowserForWorkspace(ws.hostId, ws.workspaceId)}
        onOpenScripts={(ws) =>
          dockRef?.addPanel(`scripts:${ws.hostId}:${ws.workspaceId}`, "center")
        }
        onOpenWorkflows={(ws) => openWorkflowsForWorkspace(ws.hostId, ws.workspaceId)}
        onOpenInNewWindow={(route) => props.onOpenWindowRoute(route)}
        onCopyDeepLink={(link) =>
          setShellStatusBanner(`${t("shell.actions.deepLinkCopied")}: ${link}`)
        }
      />
    );
  };

  const renderTab = (tab: DockTab): JSX.Element => (
    <View class="flex-row items-center gap-1.5">
      <Text class="text-xs font-medium">{panelTitle(tab.panel)}</Text>
      {tab.closable ? (
        <IconButton
          testID={`dock-close-${tab.panel}`}
          icon="x"
          size="sm"
          variant="ghost"
          accessibilityLabel={`${t("shell.dock.closeTab")} ${panelTitle(tab.panel)}`}
          onPress={() => dockRef?.closePanel(tab.panel)}
        />
      ) : null}
    </View>
  );

  const renderToolbar = (tab: DockTab): JSX.Element => {
    const edges = computePaneEdgeInsets(dockLayout(), tab.group);
    return (
      <View
        class="flex-row items-center gap-1"
        style={edges.touchesRight ? { paddingRight: 4 } : undefined}
      >
        <IconButton
          testID={`dock-split-${tab.panel}`}
          icon="external-link"
          size="sm"
          variant="ghost"
          accessibilityLabel={t("shell.dock.splitSidePane")}
          onPress={() => dockRef?.splitAt(tab.group, "side-pane", "right")}
        />
        <IconButton
          testID={`dock-zoom-${tab.panel}`}
          icon={tab.zoomed ? "minus" : "sparkles"}
          size="sm"
          variant="ghost"
          selected={tab.zoomed}
          accessibilityLabel={tab.zoomed ? t("shell.dock.restorePane") : t("shell.dock.zoomPane")}
          onPress={() => dockRef?.toggleZoom(tab.group)}
        />
      </View>
    );
  };

  // Expose dockRef lookup to parent command bus wiring via stable ref callback.
  const bindRef = (ref: DockAreaRef) => {
    dockRef = ref;
    activeDockRef = ref;
  };

  return (
    <View testID="app-shell-root" class="flex-1 bg-background text-foreground">
      <TitleBar testID="app-title-bar" class="min-h-10">
        <View class="flex-row items-center gap-2">
          <IconButton
            testID="titlebar-toggle-sidebar"
            icon={sidebarOpen() ? "chevron-left" : "chevron-right"}
            size="sm"
            variant="ghost"
            accessibilityLabel={t("shell.titleBar.toggleSidebar")}
            onPress={() => void commandBus.execute(COMMAND_IDS.sidebarToggle, "button")}
          />
          <Text role="header" class="text-sm font-semibold text-sidebar-foreground">
            {t("app.name")}
          </Text>
          {() =>
            !isMultiWindowSupported() ? (
              <StatusPill testID="single-window-badge" size="sm" tone="info">
                {t("shell.titleBar.singleWindowMode")}
              </StatusPill>
            ) : null
          }
          {() =>
            zoomedPanel() ? (
              <Badge testID="dock-zoomed-badge" variant="secondary" size="sm">
                {t("shell.dock.zoomPane")}
              </Badge>
            ) : null
          }
        </View>

        <View class="flex-row items-center gap-1.5">
          {platform.desktop ? (
            <Button
              testID="titlebar-command-center"
              variant="outline"
              size="sm"
              accessibilityLabel={t("shell.titleBar.commandCenter")}
              onPress={() => void commandBus.execute(COMMAND_IDS.commandCenterOpen, "button")}
            >
              <View class="flex-row items-center gap-1.5">
                <Icon name="search" size="sm" tone="muted-foreground" />
                <Text class="text-xs text-foreground">{t("shell.titleBar.commandCenter")}</Text>
              </View>
            </Button>
          ) : (
            <IconButton
              testID="titlebar-command-center"
              icon="search"
              size="sm"
              variant="ghost"
              accessibilityLabel={t("shell.titleBar.commandCenter")}
              onPress={() => void commandBus.execute(COMMAND_IDS.commandCenterOpen, "button")}
            />
          )}
          {isMultiWindowSupported() ? (
            <IconButton
              testID="titlebar-new-window"
              icon="plus"
              size="sm"
              variant="ghost"
              accessibilityLabel={t("shell.titleBar.newWindow")}
              onPress={() => void commandBus.execute(COMMAND_IDS.windowNew, "button")}
            />
          ) : null}
          <IconButton
            testID="titlebar-explorer-btn"
            icon="folder"
            size="sm"
            variant="ghost"
            accessibilityLabel={t("explorer.openAction")}
            onPress={() => void commandBus.execute(COMMAND_IDS.explorerToggle, "button")}
          />
          <Button
            testID="titlebar-gallery-btn"
            variant={activeRoute().kind === "gallery" ? "secondary" : "ghost"}
            size="sm"
            onPress={() =>
              void commandBus.execute(
                activeRoute().kind === "gallery" ? COMMAND_IDS.navHome : COMMAND_IDS.navGallery,
                "button",
              )
            }
          >
            {activeRoute().kind === "gallery"
              ? t("shell.titleBar.backToWorkspace")
              : t("shell.titleBar.gallery")}
          </Button>
          <IconButton
            testID="titlebar-settings-btn"
            icon="settings"
            size="sm"
            variant="ghost"
            selected={activeRoute().kind === "settings"}
            accessibilityLabel={t("shell.titleBar.settings")}
            onPress={() => void commandBus.execute(COMMAND_IDS.navSettings, "button")}
          />
        </View>
      </TitleBar>

      {() => {
        const notice = lastPopOutNotice() ?? shellStatusBanner();
        if (!notice) return null;
        return (
          <View
            testID="shell-status-banner"
            class="flex-row items-center justify-between gap-2 border-b border-border bg-muted px-3 py-1"
          >
            <Text class="text-xs text-muted-foreground">{notice}</Text>
            <View class="flex-row items-center gap-1">
              {() =>
                lastUndoArchive() ? (
                  <Button
                    testID="shell-banner-undo-archive-btn"
                    variant="outline"
                    size="sm"
                    onPress={() => void handleUndoLastArchive()}
                  >
                    {t("shell.archive.undoAction")}
                  </Button>
                ) : null
              }
              <IconButton
                icon="x"
                size="sm"
                variant="ghost"
                accessibilityLabel={t("ui.dismiss")}
                onPress={() => {
                  lastUndoArchive.set(null);
                  setLastPopOutNotice(null);
                  setShellStatusBanner(null);
                }}
              />
            </View>
          </View>
        );
      }}

      <View class="min-h-0 flex-1">
        {() => {
          const route = activeRoute();
          if (route.kind === "gallery") {
            return props.renderGallery();
          }
          if (route.kind === "settings") {
            return props.renderSettings();
          }
          if (route.kind === "schedules") {
            return (
              <SchedulesPage
                onBack={() => navigate({ kind: "home" })}
                onOpenHostSettings={() =>
                  navigate({ kind: "settings", section: "hosts" })
                }
              />
            );
          }
          if (route.kind === "plugin") {
            return (
              <PluginScreenHost
                pluginId={route.pluginId}
                screenId={route.screenId}
                rawQuery={route.query}
              />
            );
          }
          return (
            <DockArea
              ref={bindRef}
              testID="workspace-dock-area"
              layout={dockLayout()}
              panels={[
                { id: "sidebar", closable: false, zoomable: false },
                { id: "explorer", closable: true, zoomable: false },
                { id: "overview", closable: false, zoomable: true },
                { id: "inspector", closable: false, zoomable: false },
                { id: "activity", closable: false, zoomable: false },
              ]}
              renderPanel={renderPanel}
              renderTab={renderTab}
              renderToolbar={renderToolbar}
              renderEmpty={() => (
                <View class="flex-1 items-center justify-center p-6">
                  <Text class="text-sm font-medium text-foreground">
                    {t("shell.dock.emptyTitle")}
                  </Text>
                  <Text class="text-xs text-muted-foreground">
                    {t("shell.dock.emptyDesc")}
                  </Text>
                </View>
              )}
              onLayoutChange={({ layout }) => setDockLayout(layout)}
              onZoomChange={({ panel }) => setZoomedPanel(panel)}
              onPanelDropOutside={handleDropOutside}
            />
          );
        }}
      </View>

      <CommandCenter />
      <UsageModal />
      <DesktopRealtimeVoiceHost />

      <AddProjectDialog
        open={addProjectOpen()}
        initialPath={shellAddProjectInitialPath()}
        getApi={resolveActiveHostApi}
        disposeApi
        onOpenChange={(open) => {
          addProjectOpen.set(open);
          if (!open) shellAddProjectInitialPath.set(undefined);
        }}
        onProjectAdded={({ displayName, cwd }) => {
          setShellStatusBanner(
            t("composerDeep.addProjectSuccess", { name: displayName ?? cwd }),
          );
          void refreshDirectoryMirror();
        }}
      />

      <NewWorkspaceDialog
        open={newWorkspaceOpen()}
        projects={activeProjectsForHost()}
        getApi={resolveActiveHostApi}
        disposeApi
        onOpenChange={(open) => newWorkspaceOpen.set(open)}
        onRequestAddProject={() => {
          shellAddProjectInitialPath.set(undefined);
          addProjectOpen.set(true);
        }}
        onWorkspaceCreated={({ title, cwd }) => {
          setShellStatusBanner(
            t("composerDeep.newWorkspaceProgressCreated", { name: title ?? cwd }),
          );
          void refreshDirectoryMirror();
        }}
      />

      <ArchivedWorkspacesDialog
        open={archivedOpen()}
        hostId={
          hostsMirror().find((h) => h.state === "connected")?.hostId ??
          hostsMirror()[0]?.hostId ??
          null
        }
        onOpenChange={(open) => archivedOpen.set(open)}
        onRestored={(_id, name) => {
          lastUndoArchive.set(null);
          setShellStatusBanner(t("shell.archive.restoreSuccess", { name }));
          void refreshDirectoryMirror();
        }}
      />
    </View>
  );
}

function DockEditorPanel(props: {
  panelId: string;
  hostId: string;
  workspaceId: string;
  resolveServerId: (hostId: string) => string;
}): JSX.Element {
  return (
    <EditorPanel
      testID={`dock-panel-${props.panelId}`}
      hostId={props.hostId}
      serverId={props.resolveServerId(props.hostId)}
      cwd={findWorkspaceByIds(props.hostId, props.workspaceId)?.cwd ?? "."}
      workspaceId={props.workspaceId}
      openFilePath={editorOpenFileByWs()[`${props.hostId}:${props.workspaceId}`] ?? null}
      onConflictInjected={(att) => {
        setShellStatusBanner(`${t("editorPanel.conflict.injectedNotice")} (${att.label})`);
      }}
    />
  );
}

function DockDiffPanel(props: {
  panelId: string;
  hostId: string;
  workspaceId: string;
  resolveServerId: (hostId: string) => string;
  resolveComposerAgentId: () => string | undefined;
  onActivateAgent: (agentId: string) => void;
}): JSX.Element {
  const activeCompareKey = signal<string | undefined>(undefined);
  const wsCwd = () => findWorkspaceByIds(props.hostId, props.workspaceId)?.cwd ?? "";
  const serverId = () => props.resolveServerId(props.hostId);

  let seq = 0;
  let unmounted = false;

  cleanup(() => {
    unmounted = true;
    seq += 1;
  });

  effect(() => {
    const hostId = props.hostId;
    const cwd = wsCwd();
    const server = serverId();
    const override = getDiffCompareOverride(props.workspaceId);
    const mode = override?.mode ?? "working_tree";
    const base = override?.base ?? (mode === "unstaged" ? "INDEX" : "HEAD");
    const head = override?.head ?? (mode === "staged" ? "INDEX" : "WORKTREE");
    const mergeBase = override?.mergeBase;
    const ignoreWhitespace = override?.ignoreWhitespace;

    const mySeq = ++seq;
    let stopDiffEvents: (() => void) | null = null;
    let subscribedId: string | null = null;
    let effectDisposed = false;

    const releaseSub = () => {
      if (stopDiffEvents) {
        stopDiffEvents();
        stopDiffEvents = null;
      }
      if (subscribedId && hostId) {
        const subId = subscribedId;
        subscribedId = null;
        try {
          const cleanupApi = HostRuntime.getApi(hostId);
          void cleanupApi
            .diffUnsubscribe(subId, props.workspaceId)
            .catch(() => {})
            .finally(() => cleanupApi.dispose());
        } catch {
          // Host disconnected; ignore teardown errors.
        }
      }
    };

    if (hostId && cwd) {
      let api: HostApi | null = null;
      try {
        api = HostRuntime.getApi(hostId);
        stopDiffEvents = api.onDiffEvent(cwd, (ev) => {
          if (unmounted || effectDisposed || mySeq !== seq) return;
          applyDiffStreamEvent(ev);
          activeCompareKey.set(ev.compareKey);
        });

        const comparePayload: Record<string, unknown> = { mode };
        if (override?.base) comparePayload.base = override.base;
        if (override?.head) comparePayload.head = override.head;
        if (mergeBase) comparePayload.mergeBase = mergeBase;
        if (ignoreWhitespace !== undefined) comparePayload.ignoreWhitespace = ignoreWhitespace;

        const apiRef = api;
        const getPromise = apiRef
          .checkoutDiffGet(cwd, comparePayload)
          .then((snap) => {
            if (unmounted || effectDisposed || mySeq !== seq) return null;
            setGitDiff(server, cwd, snap, activeCompareKey());
            return snap;
          })
          .catch(() => null);

        const subPromise = apiRef
          .diffSubscribe({
            cwd,
            base,
            head,
            mergeBase: mergeBase ?? null,
            ignoreWhitespace: ignoreWhitespace ?? null,
            highlight: true,
            consumerId: props.workspaceId,
          })
          .then(async (sub) => {
            if (unmounted || effectDisposed || mySeq !== seq) {
              try {
                const staleApi = HostRuntime.getApi(hostId);
                await staleApi.diffUnsubscribe(sub.subscriptionId, props.workspaceId);
                staleApi.dispose();
              } catch {
                // ignore
              }
              return;
            }
            subscribedId = sub.subscriptionId;
            activeCompareKey.set(sub.compareKey);
            const snap = await getPromise;
            if (snap && !unmounted && !effectDisposed && mySeq === seq) {
              setGitDiff(server, cwd, snap, sub.compareKey);
            }
          })
          .catch(() => {
            // Non-git directories or disconnected hosts fall back gracefully to one-shot state.
          });

        void Promise.allSettled([getPromise, subPromise]).finally(() => {
          apiRef.dispose();
        });
      } catch {
        api?.dispose();
        releaseSub();
      }
    }

    cleanup(() => {
      effectDisposed = true;
      releaseSub();
    });
  });

  return (
    <DiffReviewPanel
      testID={`dock-panel-${props.panelId}`}
      workspaceId={props.workspaceId}
      agentOrDraftId={props.resolveComposerAgentId()}
      snapshot={getGitDiff(serverId(), wsCwd() || ".", activeCompareKey())}
      filePath={diffTargetFileByWs()[`${props.hostId}:${props.workspaceId}`] ?? undefined}
      onPackagedToComposer={(bundle) => {
        setShellStatusBanner(
          t("diffReview.packagedNotice", {
            count: bundle.commentCount,
            files: bundle.fileCount,
          }),
        );
        const agentId = props.resolveComposerAgentId();
        if (agentId) {
          props.onActivateAgent(agentId);
        }
      }}
    />
  );
}

function DockBranchSwitcherPanel(props: {
  panelId: string;
  hostId: string;
  workspaceId: string;
  resolveServerId: (hostId: string) => string;
  onOpenFile: (relPath: string) => void;
}): JSX.Element {
  return (
    <BranchSwitcher
      testID={`dock-panel-${props.panelId}`}
      hostId={props.hostId}
      serverId={props.resolveServerId(props.hostId)}
      cwd={findWorkspaceByIds(props.hostId, props.workspaceId)?.cwd ?? "."}
      workspaceId={props.workspaceId}
      onOpenFile={props.onOpenFile}
      onConflictInjected={(att) => {
        setShellStatusBanner(`${t("editorPanel.conflict.injectedNotice")} (${att.label})`);
      }}
    />
  );
}

function DockForgePanel(props: {
  panelId: string;
  hostId: string;
  workspaceId: string;
  resolveServerId: (hostId: string) => string;
  onViewDiff: (target: ForgeViewDiffTarget) => void;
}): JSX.Element {
  return (
    <ChangeRequestPanel
      testID={`dock-panel-${props.panelId}`}
      serverId={props.resolveServerId(props.hostId)}
      cwd={findWorkspaceByIds(props.hostId, props.workspaceId)?.cwd ?? "."}
      getApi={() => {
        try {
          return HostRuntime.getApi(props.hostId);
        } catch {
          return null;
        }
      }}
      disposeApi
      onViewDiff={props.onViewDiff}
    />
  );
}

function DockWorkflowsPanel(props: {
  panelId: string;
  hostId: string;
  workspaceId: string;
}): JSX.Element {
  const store = createWorkflowStore();
  const projectRoot = computed(() =>
    props.workspaceId
      ? (findWorkspaceByIds(props.hostId, props.workspaceId)?.cwd ?? null)
      : null,
  );
  effect(() => {
    const hostId = props.hostId;
    const cwd = projectRoot();
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(hostId);
      store.attachClient(createHostApiWorkflowClient(api), {
        projectRoot: cwd,
      });
    } catch {
      // Host unavailable; panel shows empty/offline state cleanly.
    }
    return () => {
      store.dispose();
      api?.dispose();
    };
  });
  return <WorkflowsPanel testID={`dock-panel-${props.panelId}`} store={store} />;
}

interface BrowserPanelMeta {
  hostId: string;
  workspaceId: string;
  profileId: string;
}

function encodeBrowserPanelId(hostId: string, workspaceId: string, profileId: string): string {
  return `browser:${encodeURIComponent(hostId)}:${encodeURIComponent(workspaceId)}:${encodeURIComponent(profileId)}:${Date.now()}`;
}

function safeDecodeSegment(value: string): string {
  try {
    return decodeURIComponent(value);
  } catch {
    return value;
  }
}

function parseBrowserPanelId(id: string): BrowserPanelMeta {
  const meta = browserPanelMetaByPanel()[id];
  if (meta) return meta;
  const parts = id.slice(8).split(":");
  return {
    hostId: safeDecodeSegment(parts[0] ?? ""),
    workspaceId: safeDecodeSegment(parts[1] ?? ""),
    profileId: safeDecodeSegment(parts[2] ?? "") || "default",
  };
}

let activeDockRef: DockAreaRef | null = null;
const shellAddProjectOpen = signal(false);
const shellAddProjectInitialPath = signal<string | undefined>(undefined);
const shellNewWorkspaceOpen = signal(false);
const shellArchivedOpen = signal(false);
const editorOpenFileByWs = signal<Record<string, string | null>>({});
const diffTargetFileByWs = signal<Record<string, string | null>>({});
const browserInitialUrlByPanel = signal<Record<string, string>>({});
const browserPanelMetaByPanel = signal<Record<string, BrowserPanelMeta>>({});
const lastAgentByWs = signal<Record<string, string>>({});

/** Returns the most recently mounted shell `DockAreaRef` (for single command bus actions). */
export function getActiveDockRef(): DockAreaRef | null {
  return activeDockRef;
}

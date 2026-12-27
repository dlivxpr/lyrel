import { colorScheme, locale, platform, setColorScheme, signal, Text, View, type JSX, type Point } from "nsh";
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
  bumpPanelCounter,
  computePaneEdgeInsets,
  dockLayout,
  lastPopOutNotice,
  nextPopOutPlacement,
  panelCounter,
  setCommandCenterOpen,
  setDockLayout,
  setLastPopOutNotice,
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
          return (
            <DockArea
              ref={bindRef}
              testID="workspace-dock-area"
              layout={dockLayout()}
              panels={[
                { id: "sidebar", closable: false, zoomable: false },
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

let activeDockRef: DockAreaRef | null = null;
const shellAddProjectOpen = signal(false);
const shellAddProjectInitialPath = signal<string | undefined>(undefined);
const shellNewWorkspaceOpen = signal(false);
const shellArchivedOpen = signal(false);

/** Returns the most recently mounted shell `DockAreaRef` (for single command bus actions). */
export function getActiveDockRef(): DockAreaRef | null {
  return activeDockRef;
}

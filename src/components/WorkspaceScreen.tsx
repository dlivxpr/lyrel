import { cleanup, effect, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { HostRuntime, type HostApi } from "lyrel-native";
import { COMMAND_IDS, commandBus } from "../actions";
import { WorkspaceScriptsPanel } from "../automation/scripts";
import {
  createHostApiWorkflowClient,
  createWorkflowStore,
  WorkflowsPanel,
} from "../automation/workflows";
import { BrowserTabPane, isRemoteHostUrl } from "../browser";
import {
  parseProviderSnapshots,
  resolveAvailableModels,
  type SubagentTrackItem,
} from "../composer";
import { DiffReviewPanel } from "../diff";
import { BranchSwitcher, EditorPanel } from "../editor";
import { ExplorerSidebar } from "../explorer";
import { ChangeRequestPanel, type ForgeViewDiffTarget } from "../forge";
import { findPluginPanel, PluginPanelHost } from "../plugins";
import { formatDeepLink, isMultiWindowSupported, navigate, type AppRoute } from "../router";
import {
  applyDiffStreamEvent,
  getDiffCompareOverride,
  getGitDiff,
  setDiffCompareOverride,
  setGitDiff,
  setShellStatusBanner,
} from "../store";
import {
  Button,
  Icon,
  IconButton,
  Menu,
  MenuItem,
  MenuSeparator,
  ProviderIcon,
  ResizablePanel,
  ResizablePanelGroup,
  Spinner,
  WindowDragBar,
} from "../ui";
import { AgentSessionPane, SubagentTimelinePane, type ForkResultEvent } from "./AgentSessionPane";
import {
  findWorkspaceByIds,
  hostsMirror,
  type DirectoryWorkspaceView,
} from "./directory_state";
import { TerminalPane } from "./TerminalPane";

export type WorkspaceTabKind =
  | "agent"
  | "terminal"
  | "browser"
  | "editor"
  | "diff"
  | "branches"
  | "forge"
  | "scripts"
  | "workflows"
  | "subagent"
  | "plugin";

export interface WorkspaceTabItem {
  readonly id: string;
  readonly kind: WorkspaceTabKind;
  readonly title: string;
  readonly providerId?: string;
  readonly modelId?: string;
  readonly thinkingId?: string;
  readonly agentId?: string;
  readonly subagentId?: string;
  readonly parentAgentId?: string;
  readonly filePath?: string | null;
  readonly browserUrl?: string;
  readonly profileId?: string;
  readonly terminalProfile?: string;
  readonly pluginId?: string;
  readonly pluginPanelId?: string;
}

export type SidePaneTabKind = "files" | "changes" | "branches" | "forge" | "scripts" | "workflows";

export interface WorkspaceScreenProps {
  /** Active workspace being displayed. */
  workspace: DirectoryWorkspaceView;
  /** Whether the left sidebar is open (controls collapsed top-left controls). */
  sidebarOpen: boolean;
  /** Optional initial agent ID to focus immediately (e.g. right after New Workspace launch). */
  initialAgentId?: string | null;
  /** Optional initial provider/model/thinking hints from New Workspace launch. */
  initialProvider?: string;
  initialModel?: string;
  initialThinking?: string;
  /** Optional initial tab kind when opening a terminal workspace directly. */
  initialTabKind?: "agent" | "terminal";
  /** Toggle left sidebar visibility. */
  onToggleSidebar: () => void;
  /** Navigate to New Workspace screen. */
  onNewWorkspace: () => void;
  /** Open route in new desktop window. */
  onOpenInNewWindow?: (route: AppRoute) => void;
  /** Archive this workspace. */
  onArchiveWorkspace?: (ws: DirectoryWorkspaceView) => void;
}

// Per-workspace tab & side-pane state persisted in memory across workspace switches.
const tabsByWorkspace = signal<Record<string, WorkspaceTabItem[]>>({});
const activeTabByWorkspace = signal<Record<string, string>>({});
const closedTabsByWorkspace = signal<Record<string, WorkspaceTabItem[]>>({});
const sidePaneOpenSignal = signal(false);
const sidePaneSizeSignal = signal(360);
const sidePaneTabSignal = signal<SidePaneTabKind>("changes");
const commitDrawerOpenSignal = signal(false);

export function toggleWorkspaceSidePane(): void {
  sidePaneOpenSignal.update((v) => !v);
}

export function setWorkspaceSidePaneOpen(open: boolean): void {
  sidePaneOpenSignal.set(open);
}

export function openWorkspaceSidePaneTab(tab: SidePaneTabKind): void {
  sidePaneTabSignal.set(tab);
  sidePaneOpenSignal.set(true);
}

export function workspaceSidePaneOpen(): boolean {
  return sidePaneOpenSignal();
}

/**
 * Paseo-aligned **Workspace Screen** (`02-workspace.png`, `08-side-pane.png`, `09-new-tab-menu.png`):
 * - Top 40px Workspace Header (`WindowDragBar`): Title + `···` menu on left;
 *   `Open in Editor v` + `PanelRight` toggle side pane on right
 * - Workspace Tab Strip: `[ProviderIcon] Tab Title [×]` + `[+]` New Tab menu + `[···]`
 * - Active Tab content (`AgentSessionPane`, `TerminalPane`, `BrowserTabPane`, `EditorPanel`, etc.)
 * - Collapsible Resizable Right Side Pane (`[Files] [Changes] [+]`, plus `> Commit` footer in Changes)
 */
export function WorkspaceScreen(props: WorkspaceScreenProps): JSX.Element {
  const wsKey = () => `${props.workspace.hostId}:${props.workspace.workspaceId}`;
  const loadingAgents = signal(false);
  const creatingTab = signal(false);
  const activeCompareKey = signal<string | undefined>(undefined);

  let disposed = false;
  let hydratedKey = "";

  cleanup(() => {
    disposed = true;
  });

  const currentTabs = (): WorkspaceTabItem[] => tabsByWorkspace()[wsKey()] ?? [];
  const currentClosedTabs = (): WorkspaceTabItem[] =>
    closedTabsByWorkspace()[wsKey()] ?? [];

  const setTabsForCurrent = (next: WorkspaceTabItem[], activeId?: string) => {
    const key = wsKey();
    tabsByWorkspace.update((prev) => ({ ...prev, [key]: next }));
    if (activeId !== undefined) {
      activeTabByWorkspace.update((prev) => ({ ...prev, [key]: activeId }));
    }
  };

  const activeTabId = (): string => {
    const key = wsKey();
    const tabs = tabsByWorkspace()[key] ?? [];
    const saved = activeTabByWorkspace()[key];
    if (saved && tabs.some((item) => item.id === saved)) {
      return saved;
    }
    return tabs[0]?.id ?? "";
  };

  const activeTab = (): WorkspaceTabItem | null => {
    const id = activeTabId();
    return currentTabs().find((item) => item.id === id) ?? null;
  };

  const pushOrFocusTab = (tab: WorkspaceTabItem) => {
    const existing = currentTabs();
    const found = existing.find((tItem) => tItem.id === tab.id);
    if (found) {
      activeTabByWorkspace.update((prev) => ({ ...prev, [wsKey()]: found.id }));
      return;
    }
    setTabsForCurrent([...existing, tab], tab.id);
  };

  const closeTab = (tabId: string) => {
    const key = wsKey();
    const existing = tabsByWorkspace()[key] ?? [];
    const idx = existing.findIndex((tItem) => tItem.id === tabId);
    if (idx < 0) return;
    const removed = existing[idx];
    const remaining = existing.filter((tItem) => tItem.id !== tabId);
    closedTabsByWorkspace.update((prev) => ({
      ...prev,
      [key]: [removed, ...(prev[key] ?? [])].slice(0, 12),
    }));
    const nextActive =
      activeTabId() === tabId
        ? remaining[Math.min(idx, remaining.length - 1)]?.id ?? ""
        : activeTabId();
    setTabsForCurrent(remaining, nextActive);
  };

  const reopenClosedTab = () => {
    const key = wsKey();
    const closed = closedTabsByWorkspace()[key] ?? [];
    if (closed.length === 0) return;
    const [first, ...rest] = closed;
    closedTabsByWorkspace.update((prev) => ({ ...prev, [key]: rest }));
    pushOrFocusTab(first);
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

  const createNewAgentTab = async (preferredProvider?: string) => {
    if (creatingTab()) return;
    creatingTab.set(true);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(props.workspace.hostId);
      let provider = preferredProvider ?? "pi";
      let model: string | undefined;
      let thinking: string | undefined;

      try {
        const snapRaw = await api.getProvidersSnapshot(null, null, null);
        const cats = parseProviderSnapshots(snapRaw);
        const targetCat =
          cats.find((c) => c.provider === provider && c.available) ??
          cats.find((c) => c.provider === "pi" && c.available) ??
          cats.find((c) => c.provider !== "mock" && c.available) ??
          cats.find((c) => c.available);
        if (targetCat) {
          provider = targetCat.provider;
          const models = resolveAvailableModels(cats, provider);
          const flashModel =
            provider === "pi"
              ? models.find((m) => m.id.toLowerCase().includes("k3.2-flash"))
              : undefined;
          const chosen =
            flashModel ?? models.find((m) => m.isDefault) ?? models[0];
          model = chosen?.id;
          thinking = chosen?.defaultThinkingOptionId ?? undefined;
        }
      } catch {
        // Fallback to provider defaults.
      }

      const title = props.workspace.title ?? props.workspace.displayName;
      const resp = (await api.createAgent({
        provider,
        model,
        thinking,
        cwd: props.workspace.cwd,
        workspaceId: props.workspace.workspaceId,
        title,
      })) as { payload?: { agent?: { id?: string; title?: string; provider?: string } } };

      const agentId = resp?.payload?.agent?.id;
      if (!agentId) {
        throw new Error("Failed to create agent session");
      }

      pushOrFocusTab({
        id: `agent:${agentId}`,
        kind: "agent",
        title: resp?.payload?.agent?.title ?? title,
        providerId: resp?.payload?.agent?.provider ?? provider,
        modelId: model,
        thinkingId: thinking,
        agentId,
      });
    } catch (err) {
      setShellStatusBanner(String(err));
    } finally {
      api?.dispose();
      creatingTab.set(false);
    }
  };

  const openTerminalTab = (profileName?: string) => {
    const id = `terminal:${Date.now()}`;
    pushOrFocusTab({
      id,
      kind: "terminal",
      title: profileName ?? t("terminal.title"),
      terminalProfile: profileName,
    });
  };

  const openBrowserTab = (url?: string, profileId = "default") => {
    const id = `browser:${profileId}:${Date.now()}`;
    pushOrFocusTab({
      id,
      kind: "browser",
      title: t("browser.title"),
      browserUrl: url ?? "about:blank",
      profileId,
    });
  };

  const openEditorTab = (relPath?: string | null) => {
    const fileTitle = relPath
      ? relPath.split("/").pop() ?? relPath
      : t("shell.dock.editorTab");
    const id = relPath ? `editor:${relPath}` : "editor:default";
    pushOrFocusTab({
      id,
      kind: "editor",
      title: fileTitle,
      filePath: relPath ?? null,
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

  // Hydrate initial tabs for a workspace when switched into view.
  effect(() => {
    const ws = props.workspace;
    const key = `${ws.hostId}:${ws.workspaceId}`;
    const explicitAgent = props.initialAgentId ?? null;
    const explicitKind = props.initialTabKind;

    if (explicitAgent) {
      const existing = tabsByWorkspace()[key] ?? [];
      const tabId = `agent:${explicitAgent}`;
      if (!existing.some((tItem) => tItem.id === tabId)) {
        setTabsForCurrent(
          [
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
          ],
          tabId,
        );
      } else {
        activeTabByWorkspace.update((prev) => ({ ...prev, [key]: tabId }));
      }
      hydratedKey = key;
      return;
    }

    if (explicitKind === "terminal") {
      const existing = tabsByWorkspace()[key] ?? [];
      if (existing.length === 0) {
        openTerminalTab();
      }
      hydratedKey = key;
      return;
    }

    if (hydratedKey === key || (tabsByWorkspace()[key]?.length ?? 0) > 0) {
      hydratedKey = key;
      return;
    }
    hydratedKey = key;

    // Query daemon for existing agents belonging to this workspace.
    queueMicrotask(() => {
      if (!disposed) loadingAgents.set(true);
    });
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(ws.hostId);
      const apiRef = api;
      void apiRef
        .listAgents(false, false)
        .then((raw) => {
          if (disposed) return;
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
          const matching = allAgents.filter(
            (a) =>
              a.workspaceId === ws.workspaceId ||
              (typeof a.cwd === "string" && a.cwd === ws.cwd),
          );
          if (matching.length > 0) {
            const loadedTabs: WorkspaceTabItem[] = matching.map((a) => ({
              id: `agent:${String(a.id ?? "")}`,
              kind: "agent",
              title: String(a.title ?? ws.title ?? ws.displayName),
              providerId: typeof a.provider === "string" ? a.provider : "pi",
              modelId: typeof a.model === "string" ? a.model : undefined,
              thinkingId: typeof a.thinking === "string" ? a.thinking : undefined,
              agentId: String(a.id ?? ""),
            }));
            setTabsForCurrent(loadedTabs, loadedTabs[0]?.id ?? "");
          }
        })
        .catch(() => {
          // Offline host or empty agents list.
        })
        .finally(() => {
          apiRef.dispose();
          if (!disposed) loadingAgents.set(false);
        });
    } catch {
      api?.dispose();
      queueMicrotask(() => {
        if (!disposed) loadingAgents.set(false);
      });
    }
  });

  // Subscribe to git diff snapshot whenever the Right Side Pane is showing Changes.
  effect(() => {
    if (!sidePaneOpenSignal() || sidePaneTabSignal() !== "changes") return;
    const hostId = props.workspace.hostId;
    const cwd = props.workspace.cwd;
    const server = resolveServerId();
    const override = getDiffCompareOverride(props.workspace.workspaceId);
    const mode = override?.mode ?? "working_tree";

    let active = true;
    let api: HostApi | null = null;
    let stopDiffEvents: (() => void) | null = null;
    try {
      api = HostRuntime.getApi(hostId);
      const apiRef = api;
      stopDiffEvents = apiRef.onDiffEvent(cwd, (ev) => {
        if (!active) return;
        applyDiffStreamEvent(ev);
        activeCompareKey.set(ev.compareKey);
      });
      void apiRef
        .checkoutDiffGet(cwd, { mode })
        .then((snap) => {
          if (!active) return;
          setGitDiff(server, cwd, snap, activeCompareKey());
        })
        .catch(() => {
          // Non-git directory renders clean "Not a git repository" state.
        })
        .finally(() => {
          apiRef.dispose();
        });
    } catch {
      api?.dispose();
    }
    return () => {
      active = false;
      stopDiffEvents?.();
    };
  });

  const renderTabIcon = (tab: WorkspaceTabItem): JSX.Element => {
    if (tab.kind === "agent" && tab.providerId) {
      return <ProviderIcon provider={tab.providerId} size="sm" />;
    }
    switch (tab.kind) {
      case "terminal":
        return <Icon name="terminal" size="sm" tone="muted-foreground" />;
      case "browser":
        return <Icon name="globe" size="sm" tone="muted-foreground" />;
      case "editor":
        return <Icon name="file" size="sm" tone="muted-foreground" />;
      case "diff":
        return <Icon name="file-diff" size="sm" tone="muted-foreground" />;
      case "branches":
        return <Icon name="git-branch" size="sm" tone="muted-foreground" />;
      case "forge":
        return <Icon name="git-fork" size="sm" tone="muted-foreground" />;
      case "scripts":
        return <Icon name="terminal" size="sm" tone="muted-foreground" />;
      case "workflows":
        return <Icon name="layers" size="sm" tone="muted-foreground" />;
      default:
        return <Icon name="message-square" size="sm" tone="muted-foreground" />;
    }
  };

  const renderMainTabBody = (tab: WorkspaceTabItem): JSX.Element => {
    const ws = props.workspace;
    switch (tab.kind) {
      case "agent":
        return (
          <AgentSessionPane
            testID={`workspace-agent-pane-${tab.agentId}`}
            hostId={ws.hostId}
            agentId={tab.agentId ?? ""}
            workspaceId={ws.workspaceId}
            cwd={ws.cwd}
            initialProvider={tab.providerId}
            initialModel={tab.modelId}
            initialThinking={tab.thinkingId}
            title={tab.title}
            hideHeader
            onForkAgent={handleForkAgent}
            onOpenSubagentDesktop={(item) =>
              openSubagentTab(tab.agentId ?? "", item)
            }
            onWorkspaceLinkJump={(link) => {
              openEditorTab(link.path);
            }}
          />
        );
      case "subagent":
        return (
          <SubagentTimelinePane
            hostId={ws.hostId}
            parentAgentId={tab.parentAgentId ?? ""}
            subagentId={tab.subagentId ?? ""}
            title={tab.title}
          />
        );
      case "terminal":
        return (
          <TerminalPane
            testID={`workspace-terminal-pane-${tab.id}`}
            hostId={ws.hostId}
            workspaceId={ws.workspaceId}
            cwd={ws.cwd}
            onWorkspaceLinkJump={(link) => openEditorTab(link.path)}
          />
        );
      case "browser":
        return (
          <BrowserTabPane
            testID={`workspace-browser-pane-${tab.id}`}
            tabId={tab.id}
            hostId={ws.hostId}
            workspaceId={ws.workspaceId}
            routeKey={wsKey()}
            initialProfileId={tab.profileId ?? "default"}
            initialUrl={tab.browserUrl ?? "about:blank"}
            isRemoteHost={isHostRemote()}
            onOpenNewTab={({ url, profileId }) => openBrowserTab(url, profileId)}
          />
        );
      case "editor":
        return (
          <EditorPanel
            testID={`workspace-editor-pane-${tab.id}`}
            hostId={ws.hostId}
            serverId={resolveServerId()}
            cwd={ws.cwd}
            workspaceId={ws.workspaceId}
            openFilePath={tab.filePath ?? null}
          />
        );
      case "diff":
        return (
          <DiffReviewPanel
            testID={`workspace-diff-pane-${tab.id}`}
            workspaceId={ws.workspaceId}
            snapshot={getGitDiff(resolveServerId(), ws.cwd || ".", activeCompareKey())}
          />
        );
      case "branches":
        return (
          <BranchSwitcher
            testID={`workspace-branches-pane-${tab.id}`}
            hostId={ws.hostId}
            serverId={resolveServerId()}
            cwd={ws.cwd}
            workspaceId={ws.workspaceId}
            onOpenFile={(relPath) => openEditorTab(relPath)}
          />
        );
      case "forge":
        return (
          <ChangeRequestPanel
            testID={`workspace-forge-pane-${tab.id}`}
            serverId={resolveServerId()}
            cwd={ws.cwd}
            getApi={() => {
              try {
                return HostRuntime.getApi(ws.hostId);
              } catch {
                return null;
              }
            }}
            disposeApi
            onViewDiff={(target: ForgeViewDiffTarget) => {
              setDiffCompareOverride(ws.workspaceId, {
                mode: "range",
                base: target.baseRef ?? undefined,
                head: target.headSha ?? target.headRef ?? undefined,
              });
              openWorkspaceSidePaneTab("changes");
            }}
          />
        );
      case "scripts":
        return (
          <WorkspaceScriptsPanel
            testID={`workspace-scripts-pane-${tab.id}`}
            hostId={ws.hostId}
            workspaceId={ws.workspaceId}
            workspaceTitle={ws.title ?? ws.displayName}
          />
        );
      case "workflows":
        return <WorkspaceWorkflowsHost hostId={ws.hostId} workspaceId={ws.workspaceId} />;
      case "plugin":
        return (
          <PluginPanelHost
            pluginId={tab.pluginId ?? ""}
            panelId={tab.pluginPanelId ?? ""}
            tabId={tab.id}
          />
        );
    }
  };

  return (
    <ResizablePanelGroup
      testID="workspace-screen-split"
      axis="horizontal"
      class="min-h-0 flex-1 bg-background"
    >
      {/* Main Workspace Column */}
      <ResizablePanel minSize={380} class="min-h-0 flex-1 bg-background">
        <View testID="workspace-main-column" class="min-h-0 flex-1 bg-background">
          {/* Top 40px Workspace Header (aligned horizontally with Sidebar top bar) */}
          <WindowDragBar
            testID="workspace-header-bar"
            safeLeft={!props.sidebarOpen}
            safeRight={!sidePaneOpenSignal()}
            class="justify-between border-b border-border/60 px-3"
          >
            {/* Left: Collapsed sidebar controls + Workspace Title + ··· Actions menu */}
            <View class="min-w-0 flex-1 flex-row items-center gap-1.5">
              {() =>
                !props.sidebarOpen ? (
                  <>
                    <IconButton
                      testID="collapsed-toggle-sidebar-btn"
                      icon="panel-left"
                      size="sm"
                      variant="ghost"
                      accessibilityLabel={t("shell.titleBar.toggleSidebar")}
                      onPress={props.onToggleSidebar}
                    />
                    <IconButton
                      testID="collapsed-search-btn"
                      icon="search"
                      size="sm"
                      variant="ghost"
                      accessibilityLabel={t("shell.titleBar.commandCenter")}
                      onPress={() =>
                        void commandBus.execute(COMMAND_IDS.commandCenterOpen, "button")
                      }
                    />
                    <IconButton
                      testID="collapsed-new-workspace-btn"
                      icon="plus"
                      size="sm"
                      variant="ghost"
                      accessibilityLabel={t("shell.sidebar.itemNewWorkspace")}
                      onPress={props.onNewWorkspace}
                    />
                  </>
                ) : null
              }

              <Text
                role="header"
                class="min-w-0 truncate text-sm font-medium text-foreground"
              >
                {props.workspace.title ?? props.workspace.displayName}
              </Text>

              <Menu
                testID="workspace-actions-menu-btn"
                trigger={
                  <View
                    accessibilityLabel={t("workspaceHeader.actions")}
                    class="size-7 items-center justify-center rounded-md hover:bg-accent/60"
                  >
                    <Icon name="more-horizontal" size="sm" tone="muted-foreground" />
                  </View>
                }
              >
                <MenuItem
                  onSelect={() => openUtilityTab("scripts", t("scripts.toggleButton"))}
                >
                  {t("scripts.toggleButton")}
                </MenuItem>
                <MenuItem
                  onSelect={() =>
                    openUtilityTab("workflows", t("workflows.panel.title"))
                  }
                >
                  {t("workflows.panel.openPanel")}
                </MenuItem>
                <MenuItem
                  onSelect={() =>
                    openUtilityTab("branches", t("shell.dock.branchesTab"))
                  }
                >
                  {t("shell.workspaceView.openBranches")}
                </MenuItem>
                <MenuItem
                  onSelect={() => openUtilityTab("forge", t("shell.dock.forgeTab"))}
                >
                  {t("shell.workspaceView.openForge")}
                </MenuItem>
                <MenuSeparator />
                <MenuItem
                  onSelect={() => {
                    const link = formatDeepLink({
                      kind: "workspace",
                      hostId: props.workspace.hostId,
                      workspaceId: props.workspace.workspaceId,
                    });
                    setShellStatusBanner(
                      `${t("shell.actions.deepLinkCopied")}: ${link}`,
                    );
                  }}
                >
                  {t("shell.workspaceView.copyDeepLink")}
                </MenuItem>
                {isMultiWindowSupported() && props.onOpenInNewWindow ? (
                  <MenuItem
                    onSelect={() =>
                      props.onOpenInNewWindow?.({
                        kind: "workspace",
                        hostId: props.workspace.hostId,
                        workspaceId: props.workspace.workspaceId,
                      })
                    }
                  >
                    {t("shell.workspaceView.openNewWindow")}
                  </MenuItem>
                ) : null}
                {props.onArchiveWorkspace ? (
                  <>
                    <MenuSeparator />
                    <MenuItem
                      destructive
                      onSelect={() => props.onArchiveWorkspace?.(props.workspace)}
                    >
                      {t("shell.sidebar.contextArchive")}
                    </MenuItem>
                  </>
                ) : null}
              </Menu>
            </View>

            {/* Right: Open in Editor split control + Toggle Side Pane */}
            <View class="shrink-0 flex-row items-center gap-1">
              <Menu
                testID="workspace-open-editor-btn"
                trigger={
                  <View
                    accessibilityLabel={t("workspaceHeader.openInEditor")}
                    class="h-7 flex-row items-center gap-1 rounded-md border border-border bg-surface-1 px-2 hover:bg-accent/60"
                  >
                    <Icon name="code-2" size="sm" tone="info" />
                    <Icon name="chevron-down" size="sm" tone="muted-foreground" />
                  </View>
                }
              >
                <MenuItem onSelect={() => openEditorTab(null)}>
                  {t("shell.workspaceView.openEditor")}
                </MenuItem>
                <MenuItem onSelect={() => openTerminalTab()}>
                  {t("terminal.openTab")}
                </MenuItem>
                <MenuItem onSelect={() => openWorkspaceSidePaneTab("files")}>
                  {t("explorer.title")}
                </MenuItem>
              </Menu>

              <IconButton
                testID="workspace-toggle-side-pane-btn"
                icon="panel-right"
                size="sm"
                variant="ghost"
                selected={sidePaneOpenSignal()}
                accessibilityLabel={t("workspaceHeader.toggleSidePane")}
                onPress={() => toggleWorkspaceSidePane()}
              />
            </View>
          </WindowDragBar>

          {/* Workspace Tab Strip (`[ProviderIcon] Tab [x]` + `[+]` menu + `···`) */}
          <View
            testID="workspace-tab-bar"
            class="h-9 shrink-0 flex-row items-center justify-between gap-1 border-b border-border/70 bg-background px-2"
          >
            <View class="min-w-0 flex-1 flex-row items-center gap-1">
              {() =>
                currentTabs().map((tab) => {
                  const isActive = activeTabId() === tab.id;
                  return (
                    <View
                      testID={`workspace-tab-${tab.id}`}
                      class={`h-7 max-w-48 flex-row items-center gap-1.5 rounded-md px-2 ${
                        isActive
                          ? "bg-surface-2 text-foreground"
                          : "bg-transparent text-muted-foreground hover:bg-surface-2/50"
                      }`}
                    >
                      <Button
                        variant="ghost"
                        size="sm"
                        class="h-6 min-w-0 flex-1 justify-start gap-1.5 px-0.5 py-0"
                        onPress={() =>
                          activeTabByWorkspace.update((prev) => ({
                            ...prev,
                            [wsKey()]: tab.id,
                          }))
                        }
                      >
                        <View class="min-w-0 flex-row items-center gap-1.5">
                          {renderTabIcon(tab)}
                          <Text
                            class={`truncate text-xs ${
                              isActive
                                ? "font-medium text-foreground"
                                : "text-muted-foreground"
                            }`}
                          >
                            {tab.title}
                          </Text>
                        </View>
                      </Button>
                      <IconButton
                        testID={`workspace-tab-close-${tab.id}`}
                        icon="x"
                        size="sm"
                        variant="ghost"
                        accessibilityLabel={`${t("shell.dock.closeTab")} ${tab.title}`}
                        onPress={() => closeTab(tab.id)}
                      />
                    </View>
                  );
                })
              }

              {/* `+` New Tab Menu matching Paseo 09-new-tab-menu.png */}
              <Menu
                testID="workspace-new-tab-btn"
                trigger={
                  <View
                    accessibilityLabel={t("workspaceHeader.newTab")}
                    class="size-7 items-center justify-center rounded-md hover:bg-accent/60"
                  >
                    <Icon name="plus" size="sm" tone="muted-foreground" />
                  </View>
                }
              >
                <MenuItem onSelect={() => void createNewAgentTab()}>
                  {t("workspaceHeader.tabAgent")}
                </MenuItem>
                <MenuItem onSelect={() => openTerminalTab()}>
                  {t("workspaceHeader.tabTerminal")}
                </MenuItem>
                <MenuItem onSelect={() => openBrowserTab()}>
                  {t("workspaceHeader.tabBrowser")}
                </MenuItem>
                <MenuSeparator />
                <MenuItem
                  disabled={currentClosedTabs().length === 0}
                  onSelect={() => reopenClosedTab()}
                >
                  {t("workspaceHeader.reopenClosedTab")}
                </MenuItem>
                <MenuSeparator />
                <MenuItem onSelect={() => openTerminalTab("Claude Code")}>
                  Claude Code
                </MenuItem>
                <MenuItem onSelect={() => openTerminalTab("Codex")}>
                  Codex
                </MenuItem>
                <MenuItem onSelect={() => openTerminalTab("OpenCode")}>
                  OpenCode
                </MenuItem>
                <MenuItem onSelect={() => void createNewAgentTab("pi")}>
                  Pi
                </MenuItem>
                <MenuSeparator />
                <MenuItem
                  onSelect={() => navigate({ kind: "settings", section: "terminals" })}
                >
                  {t("workspaceHeader.editProfiles")}
                </MenuItem>
              </Menu>
            </View>

            {/* Far-right `···` pane actions menu */}
            <Menu
              testID="workspace-tab-more-btn"
              trigger={
                <View
                  accessibilityLabel={t("workspaceHeader.moreActions")}
                  class="size-7 items-center justify-center rounded-md hover:bg-accent/60"
                >
                  <Icon name="more-horizontal" size="sm" tone="muted-foreground" />
                </View>
              }
            >
              <MenuItem onSelect={() => openWorkspaceSidePaneTab("files")}>
                {t("explorer.title")}
              </MenuItem>
              <MenuItem onSelect={() => openWorkspaceSidePaneTab("changes")}>
                {t("workspaceHeader.sideChanges")}
              </MenuItem>
              <MenuItem onSelect={() => openEditorTab(null)}>
                {t("shell.workspaceView.openEditor")}
              </MenuItem>
              <MenuItem
                onSelect={() =>
                  openUtilityTab("branches", t("shell.dock.branchesTab"))
                }
              >
                {t("shell.workspaceView.openBranches")}
              </MenuItem>
              <MenuItem
                onSelect={() => openUtilityTab("forge", t("shell.dock.forgeTab"))}
              >
                {t("shell.workspaceView.openForge")}
              </MenuItem>
            </Menu>
          </View>

          {/* Active Tab Content Area */}
          <View class="min-h-0 flex-1 bg-background">
            {() => {
              if (loadingAgents() || creatingTab()) {
                return (
                  <View class="flex-1 items-center justify-center gap-2">
                    <Spinner size="md" />
                    <Text class="text-xs text-muted-foreground">
                      {t("ui.pending")}
                    </Text>
                  </View>
                );
              }
              const current = activeTab();
              if (!current) {
                return (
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
                  </View>
                );
              }
              return renderMainTabBody(current);
            }}
          </View>
        </View>
      </ResizablePanel>

      {/* Collapsible Resizable Right Side Pane (`08-side-pane.png`) */}
      <ResizablePanel
        testID="workspace-side-pane"
        size={sidePaneSizeSignal()}
        minSize={260}
        maxSize={640}
        fixed
        visible={sidePaneOpenSignal()}
        onResize={({ size }) => sidePaneSizeSignal.set(size)}
        class="min-h-0 bg-background"
      >
        <View class="min-h-0 flex-1 bg-background">
          {/* Unified Top 40px Side Pane Header (`[Files] [Changes] [+]` + native window controls inset) */}
          <WindowDragBar
            testID="side-pane-header-bar"
            safeRight
            class="justify-between border-b border-border/60 px-2"
          >
            <View class="flex-row items-center gap-1">
              <Button
                testID="side-pane-tab-files"
                variant="ghost"
                size="sm"
                selected={sidePaneTabSignal() === "files"}
                class={`h-7 gap-1.5 rounded-md px-2 ${
                  sidePaneTabSignal() === "files"
                    ? "bg-surface-2 text-foreground"
                    : "text-muted-foreground"
                }`}
                onPress={() => sidePaneTabSignal.set("files")}
              >
                <View class="flex-row items-center gap-1.5">
                  <Icon name="folder-open" size="sm" tone="muted-foreground" />
                  <Text class="text-xs font-medium">
                    {t("workspaceHeader.sideFiles")}
                  </Text>
                </View>
              </Button>

              <Button
                testID="side-pane-tab-changes"
                variant="ghost"
                size="sm"
                selected={sidePaneTabSignal() === "changes"}
                class={`h-7 gap-1.5 rounded-md px-2 ${
                  sidePaneTabSignal() === "changes"
                    ? "bg-surface-2 text-foreground"
                    : "text-muted-foreground"
                }`}
                onPress={() => sidePaneTabSignal.set("changes")}
              >
                <View class="flex-row items-center gap-1.5">
                  <Icon name="file-diff" size="sm" tone="muted-foreground" />
                  <Text class="text-xs font-medium">
                    {t("workspaceHeader.sideChanges")}
                  </Text>
                </View>
              </Button>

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
                <MenuItem onSelect={() => sidePaneTabSignal.set("branches")}>
                  {t("shell.workspaceView.openBranches")}
                </MenuItem>
                <MenuItem onSelect={() => sidePaneTabSignal.set("forge")}>
                  {t("shell.workspaceView.openForge")}
                </MenuItem>
                <MenuItem onSelect={() => sidePaneTabSignal.set("scripts")}>
                  {t("scripts.toggleButton")}
                </MenuItem>
                <MenuItem onSelect={() => sidePaneTabSignal.set("workflows")}>
                  {t("workflows.panel.openPanel")}
                </MenuItem>
              </Menu>
            </View>
            <View />
          </WindowDragBar>

          {/* Side Pane Body */}
          <View class="min-h-0 flex-1 bg-background">
            {() => {
              const tab = sidePaneTabSignal();
              const ws = props.workspace;
              if (tab === "files") {
                return (
                  <ExplorerSidebar
                    hostId={ws.hostId}
                    serverId={resolveServerId()}
                    cwd={ws.cwd}
                    workspaceId={ws.workspaceId}
                    onOpenFile={(evt) => openEditorTab(evt.path)}
                    onOpenDiff={() => {
                      sidePaneTabSignal.set("changes");
                    }}
                  />
                );
              }
              if (tab === "changes") {
                return (
                  <View class="min-h-0 flex-1">
                    <View class="min-h-0 flex-1">
                      <DiffReviewPanel
                        testID="side-pane-diff-panel"
                        workspaceId={ws.workspaceId}
                        snapshot={getGitDiff(
                          resolveServerId(),
                          ws.cwd || ".",
                          activeCompareKey(),
                        )}
                      />
                    </View>
                    {/* Collapsible `> 提交` footer matching Paseo 08-side-pane.png */}
                    <View class="shrink-0 border-t border-border/70 bg-background">
                      <Button
                        testID="side-pane-commit-toggle"
                        variant="ghost"
                        size="sm"
                        class="h-9 w-full justify-start gap-1.5 rounded-none px-3"
                        onPress={() => commitDrawerOpenSignal.update((v) => !v)}
                      >
                        <View class="flex-row items-center gap-1.5">
                          <Icon
                            name={
                              commitDrawerOpenSignal()
                                ? "chevron-down"
                                : "chevron-right"
                            }
                            size="sm"
                            tone="muted-foreground"
                          />
                          <Text class="text-xs font-medium text-foreground">
                            {t("workspaceHeader.commitAction")}
                          </Text>
                        </View>
                      </Button>
                      {() =>
                        commitDrawerOpenSignal() ? (
                          <View class="border-t border-border/60 p-2">
                            <BranchSwitcher
                              hostId={ws.hostId}
                              serverId={resolveServerId()}
                              cwd={ws.cwd}
                              workspaceId={ws.workspaceId}
                              onOpenFile={(relPath) => openEditorTab(relPath)}
                            />
                          </View>
                        ) : null
                      }
                    </View>
                  </View>
                );
              }
              if (tab === "branches") {
                return (
                  <BranchSwitcher
                    hostId={ws.hostId}
                    serverId={resolveServerId()}
                    cwd={ws.cwd}
                    workspaceId={ws.workspaceId}
                    onOpenFile={(relPath) => openEditorTab(relPath)}
                  />
                );
              }
              if (tab === "forge") {
                return (
                  <ChangeRequestPanel
                    serverId={resolveServerId()}
                    cwd={ws.cwd}
                    getApi={() => {
                      try {
                        return HostRuntime.getApi(ws.hostId);
                      } catch {
                        return null;
                      }
                    }}
                    disposeApi
                    onViewDiff={() => sidePaneTabSignal.set("changes")}
                  />
                );
              }
              if (tab === "scripts") {
                return (
                  <WorkspaceScriptsPanel
                    hostId={ws.hostId}
                    workspaceId={ws.workspaceId}
                    workspaceTitle={ws.title ?? ws.displayName}
                  />
                );
              }
              return (
                <WorkspaceWorkflowsHost
                  hostId={ws.hostId}
                  workspaceId={ws.workspaceId}
                />
              );
            }}
          </View>
        </View>
      </ResizablePanel>
    </ResizablePanelGroup>
  );
}

function WorkspaceWorkflowsHost(props: {
  hostId: string;
  workspaceId: string;
}): JSX.Element {
  const store = createWorkflowStore();
  effect(() => {
    const ws = findWorkspaceByIds(props.hostId, props.workspaceId);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(props.hostId);
      store.attachClient(createHostApiWorkflowClient(api), {
        projectRoot: ws?.cwd ?? null,
      });
    } catch {
      // Offline host.
    }
    return () => {
      store.dispose();
      api?.dispose();
    };
  });
  return <WorkflowsPanel store={store} />;
}

export function resolvePluginPanelTitle(pluginId: string, subId: string): string {
  const found = findPluginPanel(pluginId, subId);
  if (found && typeof found.title === "string") return found.title;
  return subId || pluginId;
}

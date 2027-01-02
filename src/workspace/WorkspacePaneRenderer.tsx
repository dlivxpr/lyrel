import { effect, Text, untracked, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { HostRuntime, type DiffEntryDto, type HostApi } from "lyrel-native";
import { AgentSessionPane, type ForkResultEvent } from "../agent_session/AgentSessionPane";
import { SubagentTimelinePane } from "../agent_session/SubagentTimelinePane";
import { WorkspaceScriptsPanel } from "../automation/scripts";
import {
  createHostApiWorkflowClient,
  createWorkflowStore,
  WorkflowsPanel,
} from "../automation/workflows";
import { BrowserTabPane } from "../browser";
import { TerminalPane } from "../components/TerminalPane";
import type { TerminalProgramStatusSummary } from "../components/terminal_utils";
import type { DraftOptionSelection, SubagentTrackItem } from "../composer";
import type { RichComposerHandle } from "../composer/RichComposer";
import {
  ChangesSidePane,
  DiffReviewPanel,
  type LoadedDiffEntryResult,
  type PackagedReviewBundle,
} from "../diff";
import type { DiffComposerHandoff } from "../diff/review_handoff";
import { EditorPanel } from "../editor";
import { ExplorerSidebar } from "../explorer";
import { ChangeRequestPanel, type ForgeViewDiffTarget } from "../forge";
import { GitOperationsPopover } from "../git";
import {
  findPluginPanel,
  listPluginPanels,
  PluginPanelHost,
  type PluginPanelContribution,
  type PluginPanelLocation,
} from "../plugins";
import type { ArchivedAgentSummary } from "../store/archived_agents_store";
import {
  getActiveDiffCompareKey,
  setDiffCompareOverride,
  setDiffFocusTarget,
} from "../store/code_review_store";
import { getGitDiff } from "../store/repository_surface_store";
import {
  findWorkspaceByIds,
  hostsMirror,
  projectsMirror,
  type DirectoryWorkspaceView,
} from "../store/workspace_catalog_store";
import {
  getSelectedExplorerPluginPanel,
  openWorkspaceSidePaneTab,
  type SidePaneTabKind,
  type WorkspaceTabItem,
} from "../store/workspace_tabs_store";
import { FileIcon, Icon, ProviderIcon, Spinner } from "../ui";
import { DraftAgentPane } from "./DraftAgentPane";
import { mapChangeSectionToDiffSection } from "./workspace_handoff_coordinator";
import type { WorkspaceAgentMeta } from "./workspace_realtime_sync";

export function resolveWorkspaceWorkflowProjectRoot(
  hostId: string,
  workspaceId: string,
): string | null {
  const ws = findWorkspaceByIds(hostId, workspaceId);
  if (!ws) return null;
  if (ws.projectId) {
    const project = projectsMirror().find(
      (p) => p.hostId === ws.hostId && p.projectId === ws.projectId,
    );
    if (project?.rootPath) {
      return project.rootPath;
    }
  }
  return ws.cwd ?? null;
}

export function WorkspaceWorkflowsHost(props: {
  hostId: string;
  workspaceId: string;
}): JSX.Element {
  const store = createWorkflowStore();
  effect(() => {
    const projectRoot = resolveWorkspaceWorkflowProjectRoot(
      props.hostId,
      props.workspaceId,
    );
    const host = hostsMirror().find((h) => h.hostId === props.hostId);
    const supportsWorkflows = host?.serverFeatures?.workflows ?? false;
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(props.hostId);
      store.attachClient(
        {
          ...createHostApiWorkflowClient(api),
          supportsWorkflows,
        },
        {
          projectRoot,
        },
      );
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

export function renderWorkspaceTabIcon(tab: WorkspaceTabItem): JSX.Element {
  if ((tab.kind === "agent" || tab.kind === "draft") && tab.providerId) {
    return <ProviderIcon provider={tab.providerId} size="sm" />;
  }
  switch (tab.kind) {
    case "draft":
      return <Icon name="square-pen" size="sm" tone="muted-foreground" />;
    case "terminal":
      return <Icon name="terminal" size="sm" tone="muted-foreground" />;
    case "browser":
      return <Icon name="globe" size="sm" tone="muted-foreground" />;
    case "editor":
      return tab.filePath ? (
        <FileIcon fileName={tab.filePath} size="sm" />
      ) : (
        <Icon name="file" size="sm" tone="muted-foreground" />
      );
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
    case "plugin": {
      const panelDef =
        tab.pluginId && tab.pluginPanelId
          ? findPluginPanel(tab.pluginId, tab.pluginPanelId)
          : undefined;
      return <Icon name={panelDef?.icon ?? "blocks"} size="sm" tone="muted-foreground" />;
    }
    default:
      return <Icon name="message-square" size="sm" tone="muted-foreground" />;
  }
}

export interface WorkspacePaneRendererContext {
  workspace: () => DirectoryWorkspaceView;
  wsKey: () => string;
  isDisposed: () => boolean;
  isSuspendedForArchive: () => boolean;
  resolveServerId: () => string;
  isHostRemote: () => boolean;
  activeCompareKey: () => string | undefined;
  currentTabs: () => WorkspaceTabItem[];
  agentMetaById: () => Record<string, WorkspaceAgentMeta>;
  registerComposer: (tabId: string, handle: RichComposerHandle) => void;
  pushOrFocusTab: (tab: WorkspaceTabItem) => void;
  closeTab: (tabId: string, opts?: { skipHistory?: boolean }) => void;
  replaceTabInPlace: (oldTabId: string, nextTab: WorkspaceTabItem) => void;
  nextDraftTabId: () => string;
  archiveAgentById: (agentId: string) => Promise<boolean>;
  openArchivedAgentTab: (agent: ArchivedAgentSummary) => void;
  openSubagentTab: (parentAgentId: string, item: SubagentTrackItem) => void;
  onForkAgent: (event: ForkResultEvent) => void;
  openPluginPanel: (
    panel: PluginPanelContribution,
    opts?: {
      location?: PluginPanelLocation;
      filePath?: string | null;
      rawParams?: unknown;
      titleOverride?: string;
    },
  ) => void;
  openEditorTab: (
    relPath?: string | null,
    options?: { line?: number; column?: number; preview?: boolean },
  ) => void;
  pinEditorTab: (tabId: string) => void;
  openTerminalTab: (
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
  ) => void;
  bindTerminalTabIdentity: (
    tabId: string,
    terminalId: string,
    title?: string,
    cwd?: string | null,
  ) => void;
  updateTerminalTabTitle: (tabId: string, title: string) => void;
  updateTerminalTabCwd: (tabId: string, cwd: string | null) => void;
  updateTerminalTabProgramStatus: (
    tabId: string,
    summary: TerminalProgramStatusSummary | null,
  ) => void;
  openBrowserTab: (url?: string, profileId?: string) => void;
  openUtilityTab: (
    kind: "diff" | "branches" | "forge" | "scripts" | "workflows",
    title: string,
  ) => void;
  nextDiffFocusNonce: () => number;
  targetReviewAgentId: () => string | undefined;
  activeDraftTabId: () => string;
  reviewAgentTargets: () => Array<{ value: string; title: string }>;
  refreshActiveDiffSnapshot: () => void;
  refreshHeaderGitStatus: (forceRefresh?: boolean) => Promise<void>;
  handleDirectSendReview: (bundle: PackagedReviewBundle) => Promise<void>;
  handleDiffSendToComposer: (handoff: DiffComposerHandoff) => Promise<void>;
  handleLoadDiffEntryOnDemand: (entry: DiffEntryDto) => Promise<LoadedDiffEntryResult | null>;
  handleBrowserAnnotateElement: (payload: { url: string; comment: string }) => void;
  handleBrowserScreenshotCaptured: (payload: {
    url: string;
    dataBase64: string;
    mimeType: string;
  }) => void;
  injectPathMentionToComposer: (rawPath: string) => void;
}

/**
 * 12-kind polymorphic keep-alive renderer for main `DockArea` panels.
 */
export function renderWorkspaceMainTabBody(
  ctx: WorkspacePaneRendererContext,
  tab: WorkspaceTabItem,
): JSX.Element {
  const ws = ctx.workspace();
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
          composerHandle={(handle) =>
            queueMicrotask(() => {
              if (!ctx.isDisposed()) ctx.registerComposer(tab.id, handle);
            })
          }
          hideHeader
          diffStats={(() => {
            const snap = getGitDiff(
              ctx.resolveServerId(),
              ws.cwd || ".",
              ctx.activeCompareKey(),
            );
            if (!snap || snap.files.length === 0) return null;
            let additions = 0;
            let deletions = 0;
            for (const f of snap.files) {
              for (const h of f.hunks) {
                for (const line of h.lines) {
                  if (line.kind === "add") additions += 1;
                  else if (line.kind === "remove") deletions += 1;
                }
              }
            }
            return { additions, deletions, files: snap.files.length };
          })()}
          onOpenChanges={() => openWorkspaceSidePaneTab("changes")}
          onOpenPluginPanel={(panel, agentId) =>
            ctx.openPluginPanel(panel, {
              location: panel.locations.includes("explorer")
                ? "explorer"
                : panel.locations.includes("side")
                  ? "side"
                  : "workspace",
              rawParams: { agentId },
            })
          }
          onForkAgent={ctx.onForkAgent}
          onArchiveAgent={async () => {
            const ok = await ctx.archiveAgentById(tab.agentId);
            if (ok) ctx.closeTab(tab.id);
          }}
          onReplaceWithDraft={async (sel: DraftOptionSelection) => {
            await ctx.archiveAgentById(tab.agentId);
            ctx.replaceTabInPlace(tab.id, {
              id: ctx.nextDraftTabId(),
              kind: "draft",
              title: t("workspaceHeader.newAgentDraftTitle"),
              providerId: sel.provider || undefined,
              modelId: sel.model ?? undefined,
              modeId: sel.mode,
              thinkingId: sel.thinking,
              providerOptions: sel.options,
            });
          }}
          onOpenSubagentDesktop={(item) =>
            ctx.openSubagentTab(tab.agentId ?? "", item)
          }
          onOpenParentAgent={(parentId) =>
            ctx.pushOrFocusTab({
              id: `agent:${parentId}`,
              kind: "agent",
              title: t("subagents.parent.parentAgent"),
              agentId: parentId,
            })
          }
          onWorkspaceLinkJump={(link) => {
            ctx.openEditorTab(link.path, {
              line: link.line,
              column: link.column,
              preview: true,
            });
          }}
        />
      );
    case "draft":
      return (
        <DraftAgentPane
          testID={`workspace-draft-pane-${tab.id}`}
          workspace={ws}
          draftId={tab.id}
          initialProvider={tab.providerId}
          initialModel={tab.modelId}
          initialThinking={tab.thinkingId ?? undefined}
          composerHandle={(handle) =>
            queueMicrotask(() => {
              if (!ctx.isDisposed()) ctx.registerComposer(tab.id, handle);
            })
          }
          onOpenArchivedAgent={ctx.openArchivedAgentTab}
          onAgentCreated={(created) => {
            ctx.replaceTabInPlace(tab.id, {
              id: `agent:${created.agentId}`,
              kind: "agent",
              title: created.title,
              agentId: created.agentId,
              providerId: created.providerId,
              modelId: created.modelId,
              thinkingId: created.thinkingId,
            });
          }}
        />
      );
    case "subagent": {
      const parentId = tab.parentAgentId ?? "";
      const parentTab = untracked(() =>
        ctx.currentTabs().find(
          (item): item is Extract<WorkspaceTabItem, { kind: "agent" }> =>
            item.kind === "agent" && item.agentId === parentId,
        ),
      );
      const parentMeta = untracked(() => ctx.agentMetaById()[parentId]);
      const resolvedParentTitle = parentTab?.title ?? parentMeta?.title ?? null;
      const resolvedParentProvider = parentTab?.providerId ?? parentMeta?.provider ?? null;
      return (
        <SubagentTimelinePane
          hostId={ws.hostId}
          parentAgentId={parentId}
          subagentId={tab.subagentId ?? ""}
          title={tab.title}
          parentTitle={resolvedParentTitle}
          parentProvider={resolvedParentProvider}
          parentRunning={Boolean(parentMeta?.running)}
          onOpenParentAgent={(id) =>
            ctx.pushOrFocusTab({
              id: `agent:${id}`,
              kind: "agent",
              title: resolvedParentTitle || t("subagents.parent.parentAgent"),
              agentId: id,
              providerId: resolvedParentProvider ?? undefined,
            })
          }
        />
      );
    }
    case "terminal":
      return (
        <TerminalPane
          testID={`workspace-terminal-pane-${tab.id}`}
          hostId={ws.hostId}
          workspaceId={ws.workspaceId}
          cwd={ws.cwd}
          initialCwd={tab.cwd}
          initialTerminalId={tab.terminalId}
          initialProfileId={tab.profileId}
          autoCreate={!tab.terminalId}
          reattachExisting={false}
          autoCreateCommand={tab.autoCreateCommand}
          autoCreateArgs={tab.autoCreateArgs ? [...tab.autoCreateArgs] : undefined}
          showToolbar={false}
          onClose={() => ctx.closeTab(tab.id, { skipHistory: true })}
          onTerminalAttached={(term) =>
            ctx.bindTerminalTabIdentity(tab.id, term.terminalId, term.title, term.cwd)
          }
          onTitleChange={(title) => ctx.updateTerminalTabTitle(tab.id, title)}
          onCwdChange={(cwd) => ctx.updateTerminalTabCwd(tab.id, cwd)}
          onProgramStatusChange={(summary) => ctx.updateTerminalTabProgramStatus(tab.id, summary)}
          onSplitTerminal={(direction, inheritedCwd) =>
            ctx.openTerminalTab(
              { cwd: inheritedCwd },
              undefined,
              direction === "down" ? "bottom" : "right",
            )
          }
          onWorkspaceLinkJump={(link) =>
            ctx.openEditorTab(link.path, {
              line: link.line,
              column: link.column,
              preview: true,
            })
          }
        />
      );
    case "browser":
      return (
        <BrowserTabPane
          testID={`workspace-browser-pane-${tab.id}`}
          tabId={tab.id}
          hostId={ws.hostId}
          workspaceId={ws.workspaceId}
          routeKey={ctx.wsKey()}
          initialProfileId={tab.profileId ?? "default"}
          initialUrl={tab.browserUrl ?? "about:blank"}
          isRemoteHost={ctx.isHostRemote()}
          onOpenNewTab={({ url, profileId }) => ctx.openBrowserTab(url, profileId)}
          onAnnotateElement={ctx.handleBrowserAnnotateElement}
          onScreenshotCaptured={ctx.handleBrowserScreenshotCaptured}
        />
      );
    case "editor":
      if (ctx.isSuspendedForArchive()) {
        return (
          <View class="flex-1 items-center justify-center p-4">
            <Spinner size="sm" />
          </View>
        );
      }
      return (
        <EditorPanel
          testID={`workspace-editor-pane-${tab.id}`}
          hostId={ws.hostId}
          serverId={ctx.resolveServerId()}
          cwd={ws.cwd}
          workspaceId={ws.workspaceId}
          boundFilePath={tab.filePath ?? undefined}
          hideTabBar={Boolean(tab.filePath)}
          onPromotePreview={() => ctx.pinEditorTab(tab.id)}
        />
      );
    case "diff": {
      if (ctx.isSuspendedForArchive()) {
        return (
          <View class="flex-1 items-center justify-center p-4">
            <Spinner size="sm" />
          </View>
        );
      }
      const compareKey = getActiveDiffCompareKey(ws.workspaceId);
      return (
        <DiffReviewPanel
          testID={`workspace-diff-pane-${tab.id}`}
          workspaceId={ws.workspaceId}
          serverId={ctx.resolveServerId()}
          cwd={ws.cwd}
          agentOrDraftId={ctx.targetReviewAgentId()}
          draftComposerId={ctx.activeDraftTabId()}
          snapshot={
            getGitDiff(ctx.resolveServerId(), ws.cwd || ".", compareKey) ??
            getGitDiff(ctx.resolveServerId(), ws.cwd || ".", ctx.activeCompareKey())
          }
          hideScopeControls
          onRefresh={ctx.refreshActiveDiffSnapshot}
          reviewTargets={ctx.reviewAgentTargets()}
          onDirectSendReview={ctx.handleDirectSendReview}
          onSendToComposer={(handoff) => void ctx.handleDiffSendToComposer(handoff)}
          onLoadEntryOnDemand={(entry) => ctx.handleLoadDiffEntryOnDemand(entry)}
        />
      );
    }
    case "branches":
      if (ctx.isSuspendedForArchive()) {
        return (
          <View class="flex-1 items-center justify-center p-4">
            <Spinner size="sm" />
          </View>
        );
      }
      return (
        <GitOperationsPopover
          testID={`workspace-branches-pane-${tab.id}`}
          hostId={ws.hostId}
          serverId={ctx.resolveServerId()}
          cwd={ws.cwd}
          workspaceId={ws.workspaceId}
          onOpenFile={(relPath) => ctx.openEditorTab(relPath, { preview: true })}
        />
      );
    case "forge":
      if (ctx.isSuspendedForArchive()) {
        return (
          <View class="flex-1 items-center justify-center p-4">
            <Spinner size="sm" />
          </View>
        );
      }
      return (
        <ChangeRequestPanel
          testID={`workspace-forge-pane-${tab.id}`}
          serverId={ctx.resolveServerId()}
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
    case "plugin": {
      const mergedParams: Record<string, unknown> = { cwd: ws.cwd };
      if (tab.rawParams && typeof tab.rawParams === "object" && !Array.isArray(tab.rawParams)) {
        Object.assign(mergedParams, tab.rawParams as Record<string, unknown>);
      }
      return (
        <PluginPanelHost
          pluginId={tab.pluginId ?? ""}
          panelId={tab.pluginPanelId ?? ""}
          tabId={tab.id}
          initialHostId={ws.hostId}
          filePath={tab.filePath ?? null}
          rawParams={mergedParams}
        />
      );
    }
  }
}

/**
 * Polymorphic keep-alive renderer for the collapsible right `SideDock` panels.
 */
export function renderWorkspaceSidePanePanel(
  ctx: WorkspacePaneRendererContext,
  tab: SidePaneTabKind,
): JSX.Element {
  const ws = ctx.workspace();
  if (
    ctx.isSuspendedForArchive() &&
    (tab === "files" || tab === "changes" || tab === "terminal")
  ) {
    return (
      <View class="flex-1 items-center justify-center p-4">
        <Spinner size="sm" />
      </View>
    );
  }
  if (tab === "files") {
    return (
      <ExplorerSidebar
        hostId={ws.hostId}
        serverId={ctx.resolveServerId()}
        cwd={ws.cwd}
        workspaceId={ws.workspaceId}
        hideModeTabs
        onOpenFile={(evt) => ctx.openEditorTab(evt.path, { preview: !evt.pinned })}
        onAddToChat={({ path }) => ctx.injectPathMentionToComposer(path)}
        onOpenDiff={(evt) => {
          setDiffFocusTarget(ws.workspaceId, {
            path: evt.path,
            section: mapChangeSectionToDiffSection(evt.section),
            nonce: ctx.nextDiffFocusNonce(),
          });
          ctx.openUtilityTab("diff", t("shell.dock.diffTab"));
        }}
        onOpenCommitDiff={(evt) => {
          setDiffCompareOverride(ws.workspaceId, {
            mode: "range",
            base: `${evt.sha}^`,
            head: evt.sha,
          });
          ctx.openUtilityTab("diff", t("shell.dock.diffTab"));
        }}
      />
    );
  }
  if (tab === "changes") {
    return (
      <ChangesSidePane
        testID="side-pane-changes-panel"
        hostId={ws.hostId}
        serverId={ctx.resolveServerId()}
        cwd={ws.cwd}
        workspaceId={ws.workspaceId}
        onOpenFileDiff={(target) => {
          setDiffFocusTarget(ws.workspaceId, {
            path: target.path,
            section: mapChangeSectionToDiffSection(target.section),
            nonce: ctx.nextDiffFocusNonce(),
          });
          ctx.openUtilityTab("diff", t("shell.dock.diffTab"));
        }}
        onOpenFullDiff={() => ctx.openUtilityTab("diff", t("shell.dock.diffTab"))}
        onOpenBranchManager={() => ctx.openUtilityTab("branches", t("shell.dock.branchesTab"))}
        onOpenCommitDiff={(commit) => {
          setDiffCompareOverride(ws.workspaceId, {
            mode: "range",
            base: `${commit.sha}^`,
            head: commit.sha,
          });
          ctx.openUtilityTab("diff", t("shell.dock.diffTab"));
        }}
        onRequestResolveConflicts={() => ctx.openUtilityTab("branches", t("shell.dock.branchesTab"))}
        onOpenFile={(relPath) => ctx.openEditorTab(relPath, { preview: true })}
        onAddToChat={(relPath) => ctx.injectPathMentionToComposer(relPath)}
        onGitChanged={() => void ctx.refreshHeaderGitStatus(true)}
      />
    );
  }
  if (tab === "branches") {
    return (
      <GitOperationsPopover
        hostId={ws.hostId}
        serverId={ctx.resolveServerId()}
        cwd={ws.cwd}
        workspaceId={ws.workspaceId}
        managedWorktree={ws.kind === "worktree"}
        onOpenFile={(relPath) => ctx.openEditorTab(relPath, { preview: true })}
        onGitChanged={() => void ctx.refreshHeaderGitStatus(true)}
      />
    );
  }
  if (tab === "forge") {
    return (
      <ChangeRequestPanel
        serverId={ctx.resolveServerId()}
        cwd={ws.cwd}
        getApi={() => {
          try {
            return HostRuntime.getApi(ws.hostId);
          } catch {
            return null;
          }
        }}
        disposeApi
        onViewDiff={() => openWorkspaceSidePaneTab("changes")}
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
  if (tab === "terminal") {
    return (
      <TerminalPane
        testID="side-pane-terminal-pane"
        hostId={ws.hostId}
        workspaceId={ws.workspaceId}
        cwd={ws.cwd}
        autoCreate
        showToolbar={false}
        onWorkspaceLinkJump={(link) =>
          ctx.openEditorTab(link.path, {
            line: link.line,
            column: link.column,
            preview: true,
          })
        }
      />
    );
  }
  if (tab === "agent") {
    const agentId = ctx.targetReviewAgentId();
    return agentId ? (
      <AgentSessionPane
        testID="side-pane-agent-pane"
        hostId={ws.hostId}
        agentId={agentId}
        workspaceId={ws.workspaceId}
        cwd={ws.cwd}
        hideHeader
        onWorkspaceLinkJump={(link) =>
          ctx.openEditorTab(link.path, {
            line: link.line,
            column: link.column,
            preview: true,
          })
        }
      />
    ) : (
      <View class="flex-1 items-center justify-center p-4">
        <Text class="text-sm text-muted-foreground">{t("workspaceHeader.noAgentPanel")}</Text>
      </View>
    );
  }
  if (tab === "plugin") {
    const selectedExplorer = getSelectedExplorerPluginPanel(ctx.wsKey());
    const activeMainPlugin = ctx.currentTabs().find(
      (item): item is Extract<WorkspaceTabItem, { kind: "plugin" }> => item.kind === "plugin",
    );
    const fallbackExplorer =
      listPluginPanels("explorer")[0] ??
      listPluginPanels("side")[0] ??
      listPluginPanels()[0];

    const targetPluginId =
      selectedExplorer?.pluginId ??
      activeMainPlugin?.pluginId ??
      fallbackExplorer?.pluginId;
    const targetPanelId =
      selectedExplorer?.panelId ??
      activeMainPlugin?.pluginPanelId ??
      fallbackExplorer?.id;

    return targetPluginId && targetPanelId ? (
      <PluginPanelHost
        testID={`side-pane-plugin-host-${targetPluginId}-${targetPanelId}`}
        pluginId={targetPluginId}
        panelId={targetPanelId}
        initialHostId={ws.hostId}
        rawParams={{ cwd: ws.cwd }}
        tabId={`side-pane:${ws.workspaceId}:${targetPluginId}:${targetPanelId}`}
      />
    ) : (
      <View class="flex-1 items-center justify-center p-4">
        <Text class="text-sm text-muted-foreground">{t("workspaceHeader.noPluginPanel")}</Text>
      </View>
    );
  }
  return <WorkspaceWorkflowsHost hostId={ws.hostId} workspaceId={ws.workspaceId} />;
}

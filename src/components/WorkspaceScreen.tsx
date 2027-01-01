import {
  batch,
  cleanup,
  Clipboard,
  computed,
  effect,
  lifecycle,
  platform,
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
import { HostRuntime, type DiffEntryDto, type HostApi, type TerminalProfileDto } from "lyrel-native";
import {
  COMMAND_IDS,
  commandBus,
  formatShortcutLabel,
  GLOBAL_NON_OVERLAY_WHEN,
  type CommandDefinition,
} from "../actions";
import { openImportSessionSheet } from "./AppShell";
import {
  buildSafeImageDataUrl,
  decodeBase64ToBytes,
  type ComposerAttachment,
} from "../composer/attachments";
import type { RichComposerHandle } from "../composer/RichComposer";
import {
  WorkspaceScriptsButton,
  WorkspaceScriptsPanel,
} from "../automation/scripts";
import {
  createHostApiWorkflowClient,
  createWorkflowStore,
  WorkflowsPanel,
} from "../automation/workflows";
import { BrowserTabPane, isRemoteHostUrl } from "../browser";
import {
  draftStore,
  generateIdempotencyKey,
  makeDraftKey,
  parseProviderSnapshots,
  resolveAvailableModels,
  RichComposer,
  toDaemonAttachments,
  type DraftOptionSelection,
  type SubagentTrackItem,
} from "../composer";
import {
  ChangesSidePane,
  DiffReviewPanel,
  type LoadedDiffEntryResult,
  type PackagedReviewBundle,
} from "../diff";
import type { DiffComposerHandoff } from "../diff/review_handoff";
import {
  BranchSwitcher,
  EditorPanel,
  EMPTY_CHECKOUT_STATUS,
  openWithDefaultApplication,
  parseCheckoutStatus,
  revealWithDefaultFileManager,
  type CheckoutStatusSummary,
} from "../editor";
import { clearPreservedEditorDraft, requestActiveEditorSave } from "../editor/EditorPanel";
import { fileBasename } from "../editor/file_routing";
import { ExplorerSidebar } from "../explorer";
import { ChangeRequestPanel, type ForgeViewDiffTarget } from "../forge";
import {
  buildGitActions,
  GitActionsSplitButton,
  type GitActionId,
  type GitPolicySnapshot,
} from "../git";
import { resolveDeviceType } from "../notifications";
import {
  findPluginPanel,
  listPluginPanels,
  listPluginWorkspaceHeaderButtons,
  PluginPanelHost,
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
import { formatDeepLink, isMultiWindowSupported, navigate, type AppRoute } from "../router";
import {
  applyDiffStreamEvent,
  closeWorkspaceTab,
  getActiveDiffCompareKey,
  getDiffCompareOverride,
  getEditorDirtyPaths,
  getEditorJumpTarget,
  getGitDiff,
  normalizeSurfaceCwd,
  setDiffCompareOverride,
  setDiffFocusTarget,
  setEditorDirty,
  setEditorJumpTarget,
  setFocusMode,
  setGitDiff,
  setGitStatus,
  setShellStatusBanner,
} from "../store";
import {
  Button,
  ContextMenu,
  DockArea,
  FileIcon,
  Icon,
  IconButton,
  Menu,
  MenuItem,
  MenuSeparator,
  Popover,
  ProviderIcon,
  ResizablePanel,
  ResizablePanelGroup,
  Spinner,
  WindowDragBar,
  type DockAreaLayout,
  type DockAreaRef,
} from "../ui";
import { AgentSessionPane, SubagentTimelinePane, type ForkResultEvent } from "./AgentSessionPane";
import {
  ARCHIVED_AGENTS_PREVIEW_LIMIT,
  ArchivedAgentsLauncherList,
  ArchivedAgentsSubmenu,
  archivedAgentsForWorkspace,
  formatCompactArchiveAge,
  recordArchivedAgent,
  refreshArchivedAgents,
  showAllArchivedAgents,
  type ArchivedAgentSummary,
} from "./ArchivedAgents";
import {
  WorkspaceTabRenameModal,
  type RenamingWorkspaceTab,
} from "./WorkspaceTabRenameModal";
import {
  clearWorkspaceAttention,
  findWorkspaceByIds,
  hostsMirror,
  projectsMirror,
  subscribeCheckoutChanges,
  type DirectoryWorkspaceView,
} from "./directory_state";
import { TerminalPane } from "./TerminalPane";

const workspaceEditorSaveDefs = new WeakSet<CommandDefinition>();

export type WorkspaceTabKind =
  | "agent"
  | "draft"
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

export type WorkspaceTabItem =
  | {
    readonly id: string;
    readonly kind: "agent";
    readonly title: string;
    readonly agentId: string;
    readonly providerId?: string;
    readonly modelId?: string;
    readonly thinkingId?: string;
  }
  | {
    readonly id: string;
    readonly kind: "draft";
    readonly title: string;
    readonly providerId?: string;
    readonly modelId?: string;
    readonly modeId?: string | null;
    readonly thinkingId?: string | null;
    readonly providerOptions?: Record<string, unknown>;
  }
  | {
    readonly id: string;
    readonly kind: "terminal";
    readonly title: string;
    readonly terminalId?: string;
    readonly terminalIds?: readonly string[];
    readonly profileId?: string;
    readonly autoCreateCommand?: string;
    readonly autoCreateArgs?: readonly string[];
  }
  | {
    readonly id: string;
    readonly kind: "browser";
    readonly title: string;
    readonly browserUrl?: string;
    readonly profileId?: string;
  }
  | {
    readonly id: string;
    readonly kind: "editor";
    readonly title: string;
    readonly filePath?: string | null;
    readonly pinned?: boolean;
  }
  | {
    readonly id: string;
    readonly kind: "subagent";
    readonly title: string;
    readonly parentAgentId: string;
    readonly subagentId: string;
  }
  | {
    readonly id: string;
    readonly kind: "plugin";
    readonly title: string;
    readonly pluginId: string;
    readonly pluginPanelId: string;
    readonly filePath?: string | null;
    readonly rawParams?: unknown;
  }
  | {
    readonly id: string;
    readonly kind: "diff" | "branches" | "forge" | "scripts" | "workflows";
    readonly title: string;
  };

export function applyAgentProviderUpdateToTabs(
  tabs: readonly WorkspaceTabItem[],
  patch: {
    readonly agentId: string;
    readonly providerId?: string;
    readonly modelId?: string | null;
    readonly thinkingId?: string | null;
    readonly title?: string;
  },
): { readonly tabs: WorkspaceTabItem[]; readonly changed: boolean } {
  const tid = `agent:${patch.agentId.trim()}`;
  let changed = false;
  const next = tabs.map((item) => {
    if (item.id !== tid || item.kind !== "agent") return item;
    const nextProvider =
      typeof patch.providerId === "string" && patch.providerId.trim().length > 0
        ? patch.providerId.trim()
        : item.providerId;
    const nextModel =
      typeof patch.modelId === "string"
        ? patch.modelId
        : patch.modelId === null
          ? undefined
          : item.modelId;
    const nextThinking =
      typeof patch.thinkingId === "string"
        ? patch.thinkingId
        : patch.thinkingId === null
          ? undefined
          : item.thinkingId;
    const nextTitle =
      typeof patch.title === "string" && patch.title.trim().length > 0
        ? patch.title.trim()
        : item.title;
    if (
      nextProvider === item.providerId &&
      nextModel === item.modelId &&
      nextThinking === item.thinkingId &&
      nextTitle === item.title
    ) {
      return item;
    }
    changed = true;
    return {
      ...item,
      providerId: nextProvider,
      modelId: nextModel,
      thinkingId: nextThinking,
      title: nextTitle,
    };
  });
  return { tabs: changed ? next : [...tabs], changed };
}

function stripPanelFromDockNode(node: DockNode, panelId: string): DockNode | null {
  if (node.type === "tabs") {
    const panels = node.panels.filter((p) => p !== panelId);
    if (panels.length === 0) return null;
    const prevActivePanel = node.panels[node.activeIndex ?? 0];
    const nextIdx =
      prevActivePanel && prevActivePanel !== panelId
        ? Math.max(0, panels.indexOf(prevActivePanel))
        : Math.min(node.activeIndex ?? 0, Math.max(0, panels.length - 1));
    return {
      ...node,
      panels,
      activeIndex: nextIdx,
    };
  }
  const children = node.children
    .map((child) => stripPanelFromDockNode(child, panelId))
    .filter((child): child is DockNode => child !== null);
  if (children.length === 0) return null;
  return { ...node, children };
}

function replacePanelIdInDockNode(
  node: DockNode,
  fromId: string,
  toId: string,
  selectReplaced: boolean,
): { readonly node: DockNode; readonly replaced: boolean } {
  if (node.type === "tabs") {
    const idx = node.panels.indexOf(fromId);
    if (idx < 0) return { node, replaced: false };
    const panels = node.panels.map((p) => (p === fromId ? toId : p));
    return {
      node: {
        ...node,
        panels,
        activeIndex: selectReplaced ? idx : (node.activeIndex ?? idx),
      },
      replaced: true,
    };
  }
  let replaced = false;
  const children = node.children.map((child) => {
    const res = replacePanelIdInDockNode(child, fromId, toId, selectReplaced);
    if (res.replaced) replaced = true;
    return res.node;
  });
  return { node: { ...node, children }, replaced };
}

/**
 * Replaces `oldTabId` (e.g. a promoted `draft:<id>`) in place with `nextTab` (`agent:<id>`),
 * deduplicating any concurrent `agent_update` insertion of `nextTab.id` and preserving
 * focus on `nextTab.id` whenever `oldTabId` was active.
 */
export function replaceWorkspaceTabInPlaceState(
  state: {
    readonly tabs: readonly WorkspaceTabItem[];
    readonly layout: DockAreaLayout | undefined;
    readonly activeId: string;
  },
  oldTabId: string,
  nextTab: WorkspaceTabItem,
): {
  readonly tabs: WorkspaceTabItem[];
  readonly layout: DockAreaLayout;
  readonly activeId: string;
  readonly wasActive: boolean;
} {
  const wasActive = state.activeId === oldTabId || state.activeId.length === 0;
  const nextActiveId = wasActive ? nextTab.id : state.activeId;
  const hasOld = state.tabs.some((item) => item.id === oldTabId);
  const nextTabs = hasOld
    ? state.tabs
        .filter((item) => item.id !== nextTab.id || item.id === oldTabId)
        .map((item) => (item.id === oldTabId ? nextTab : item))
    : state.tabs.some((item) => item.id === nextTab.id)
      ? state.tabs.map((item) => (item.id === nextTab.id ? nextTab : item))
      : [...state.tabs, nextTab];

  const nextIds = nextTabs.map((item) => item.id);
  const curCenter = state.layout?.center;
  if (!curCenter) {
    return {
      tabs: nextTabs,
      layout: reconcileDockLayout(state.layout, nextIds, nextActiveId),
      activeId: nextActiveId,
      wasActive,
    };
  }
  const dedupedCenter =
    hasOld && oldTabId !== nextTab.id
      ? stripPanelFromDockNode(curCenter, nextTab.id) ?? curCenter
      : curCenter;
  const swapped = replacePanelIdInDockNode(
    dedupedCenter,
    oldTabId,
    nextTab.id,
    wasActive,
  );
  const nextLayout = swapped.replaced
    ? { ...state.layout, center: swapped.node }
    : reconcileDockLayout(state.layout, nextIds, nextActiveId);
  return {
    tabs: nextTabs,
    layout: nextLayout,
    activeId: nextActiveId,
    wasActive,
  };
}

export interface DockPromotionGuard {
  readonly key: string;
  readonly targetId: string;
  readonly seq: number;
}

/**
 * Keeps `guard.targetId` selected in `incomingLayout` while a tab addition or
 * draft->agent promotion is settling in native `DockArea`.
 */
export function applyWorkspaceDockLayoutEvent(
  guard: DockPromotionGuard | null,
  key: string,
  tabs: readonly WorkspaceTabItem[],
  incomingLayout: DockAreaLayout,
): DockAreaLayout {
  if (guard && guard.key === key) {
    return reconcileDockLayout(
      incomingLayout,
      tabs.map((item) => item.id),
      guard.targetId,
    );
  }
  return incomingLayout;
}

/**
 * Evaluates a `DockArea` `onPanelActiveChange` notification while a tab addition
 * or promotion guard is active. Rejects stale focus bounces back to Tab 0 and
 * clears the guard once `DockArea` confirms `guard.targetId` is active.
 */
export function resolveWorkspacePanelActiveEvent(
  guard: DockPromotionGuard | null,
  key: string,
  panel: string,
): {
  readonly accept: boolean;
  readonly reselectTargetId: string | null;
  readonly clearGuard: boolean;
} {
  if (guard && guard.key === key) {
    if (panel !== guard.targetId) {
      return {
        accept: false,
        reselectTargetId: guard.targetId,
        clearGuard: false,
      };
    }
    return {
      accept: true,
      reselectTargetId: null,
      clearGuard: true,
    };
  }
  return {
    accept: true,
    reselectTargetId: null,
    clearGuard: false,
  };
}

/**
 * Strictly filters daemon agents belonging to `workspaceId` (SPC-01).
 * Never matches sibling workspaces that happen to share the same `cwd`.
 */
export function filterAgentsForWorkspace(
  agents: ReadonlyArray<Record<string, unknown>>,
  workspaceId: string,
): Array<Record<string, unknown>> {
  return agents.filter(
    (a) =>
      a.workspaceId === workspaceId &&
      a.background !== true &&
      a.internal !== true &&
      !a.archivedAt &&
      !(typeof a.parentAgentId === "string" && a.parentAgentId.trim().length > 0),
  );
}

type DockNode = NonNullable<DockAreaLayout["center"]>;

/**
 * Reconciles an existing `DockAreaLayout` against the latest `tabIds` and `activeId`
 * WITHOUT clobbering user splits, split sizes, zoom state, or tab ordering.
 */
export function reconcileDockLayout(
  existing: DockAreaLayout | undefined,
  tabIds: readonly string[],
  activeId: string,
): DockAreaLayout {
  const buildFallback = (): DockAreaLayout => {
    const idx = Math.max(0, tabIds.indexOf(activeId));
    return {
      center: {
        type: "split",
        id: 1,
        axis: "horizontal",
        children: [
          {
            type: "tabs",
            id: 2,
            panels: [...tabIds],
            activeIndex: tabIds.length > 0 ? idx : 0,
          },
        ],
      },
    };
  };

  if (!existing?.center) return buildFallback();

  const validSet = new Set(tabIds);
  const presentSet = new Set<string>();

  const pruneNode = (node: DockNode): DockNode | null => {
    if (node.type === "tabs") {
      const kept = node.panels.filter((p) => validSet.has(p));
      for (const p of kept) presentSet.add(p);
      if (kept.length === 0) return null;
      const activeIdx = kept.indexOf(activeId);
      return {
        ...node,
        panels: kept,
        activeIndex:
          activeIdx >= 0
            ? activeIdx
            : Math.min(node.activeIndex ?? 0, Math.max(0, kept.length - 1)),
      };
    }
    const nextChildren = node.children
      .map((child) => pruneNode(child))
      .filter((child): child is DockNode => child !== null);
    if (nextChildren.length === 0) return null;
    return { ...node, children: nextChildren };
  };

  const pruned = pruneNode(existing.center);
  if (!pruned) return buildFallback();

  const missing = tabIds.filter((id) => !presentSet.has(id));
  if (missing.length === 0) {
    return { ...existing, center: pruned };
  }

  let inserted = false;
  const appendMissing = (node: DockNode): DockNode => {
    if (inserted) return node;
    if (node.type === "tabs") {
      inserted = true;
      const merged = [...node.panels, ...missing];
      const activeIdx = merged.indexOf(activeId);
      return {
        ...node,
        panels: merged,
        activeIndex: activeIdx >= 0 ? activeIdx : node.activeIndex ?? 0,
      };
    }
    return {
      ...node,
      children: node.children.map((c) => appendMissing(c)),
    };
  };

  return {
    ...existing,
    center: appendMissing(pruned),
  };
}

/**
 * Splits `targetGroupId` (or the first `{ type: "tabs" }` group) in `existing`
 * along `side` (`"right"` -> `"horizontal"`, `"bottom"` -> `"vertical"`), creating
 * two distinct tab groups with fresh unique node IDs inside the split tree.
 */
export function splitDockLayoutTree(
  existing: DockAreaLayout | undefined,
  fallbackTabs: readonly WorkspaceTabItem[],
  targetGroupId: number | null,
  newPanelId: string,
  side: "right" | "bottom",
): DockAreaLayout {
  const fallbackIds = fallbackTabs.map((item) => item.id);
  const base = existing?.center
    ? existing
    : reconcileDockLayout(undefined, fallbackIds, fallbackIds[0] ?? "");

  const stripPanel = (node: DockNode): DockNode | null => {
    if (node.type === "tabs") {
      const panels = node.panels.filter((p) => p !== newPanelId);
      if (panels.length === 0) return null;
      return {
        ...node,
        panels,
        activeIndex: Math.min(node.activeIndex ?? 0, Math.max(0, panels.length - 1)),
      };
    }
    const children = node.children
      .map((child) => stripPanel(child))
      .filter((child): child is DockNode => child !== null);
    if (children.length === 0) return null;
    return { ...node, children };
  };

  const cleanedCenter = stripPanel(base.center) ?? base.center;

  const maxNodeId = (node: DockNode): number => {
    const own = typeof node.id === "number" ? node.id : 0;
    if (node.type === "tabs") return own;
    return node.children.reduce((acc, child) => Math.max(acc, maxNodeId(child)), own);
  };
  const maxId = Math.max(2, maxNodeId(cleanedCenter));
  const splitId = maxId + 1;
  const newGroupId = maxId + 2;

  const newLeaf: DockNode = {
    type: "tabs",
    id: newGroupId,
    panels: [newPanelId],
    activeIndex: 0,
  };
  const desiredAxis = side === "bottom" ? "vertical" : "horizontal";

  const hasGroup = (node: DockNode, id: number): boolean => {
    if (node.type === "tabs") return node.id === id;
    return node.children.some((child) => hasGroup(child, id));
  };
  const matchExactId =
    targetGroupId !== null && hasGroup(cleanedCenter, targetGroupId);

  let replaced = false;
  const replaceTargetLeaf = (node: DockNode): DockNode => {
    if (replaced) return node;
    if (node.type === "tabs") {
      if (!matchExactId || node.id === targetGroupId) {
        replaced = true;
        return {
          type: "split",
          id: splitId,
          axis: desiredAxis,
          children: [node, newLeaf],
        };
      }
      return node;
    }
    return {
      ...node,
      children: node.children.map((child) => replaceTargetLeaf(child)),
    };
  };

  const nextCenter = replaceTargetLeaf(cleanedCenter);
  if (!replaced) {
    return {
      ...base,
      center: {
        type: "split",
        id: splitId,
        axis: desiredAxis,
        children: [cleanedCenter, newLeaf],
      },
    };
  }
  return {
    ...base,
    center: nextCenter,
  };
}

/**
 * Returns `true` when `host` is a connected local/loopback desktop target eligible
 * for native OS open/reveal actions (`localIpc` or loopback `directWs`).
 */
export function canHostUseNativePathActions(
  host: { state?: string; transport?: string; url?: string } | null | undefined,
  isDesktop = platform.desktop,
): boolean {
  if (!isDesktop || !host || host.state !== "connected") return false;
  if (host.transport === "localIpc") return true;
  if (host.transport === "directWs" && typeof host.url === "string") {
    return !isRemoteHostUrl(host.url);
  }
  return false;
}

/**
 * Maps a workspace `DiffCompareOverride` to the daemon `diffSubscribe` input (SPC-09).
 */
export function mapDiffOverrideToSubscribeInput(
  cwd: string,
  workspaceId: string,
  override?: {
    mode?: string;
    base?: string;
    head?: string;
    mergeBase?: string;
    ignoreWhitespace?: boolean;
  } | null,
): {
  cwd: string;
  base: string;
  head: string;
  mergeBase: string | null;
  ignoreWhitespace: boolean;
  highlight: boolean;
  consumerId: string;
} {
  const mode = override?.mode ?? "working_tree";
  let base = "HEAD";
  let head = "WORKTREE";
  if (mode === "staged") {
    base = "HEAD";
    head = "INDEX";
  } else if (mode === "unstaged") {
    base = "INDEX";
    head = "WORKTREE";
  } else if (mode === "range") {
    base = override?.base ?? "HEAD";
    head = override?.head ?? "WORKTREE";
  }
  return {
    cwd,
    base,
    head,
    mergeBase: override?.mergeBase ?? null,
    ignoreWhitespace: Boolean(override?.ignoreWhitespace),
    highlight: true,
    consumerId: workspaceId,
  };
}

export type SidePaneTabKind = "files" | "changes" | "branches" | "forge" | "scripts" | "workflows" | "terminal" | "agent" | "plugin";

const SIDE_PANE_TAB_IDS: readonly SidePaneTabKind[] = [
  "files",
  "changes",
  "branches",
  "forge",
  "scripts",
  "workflows",
  "terminal",
  "agent",
  "plugin",
];

function sidePaneTabLabel(tab: SidePaneTabKind): string {
  switch (tab) {
    case "files": return t("workspaceHeader.sideFiles");
    case "changes": return t("workspaceHeader.sideChanges");
    case "branches": return t("shell.workspaceView.openBranches");
    case "forge": return t("shell.workspaceView.openForge");
    case "scripts": return t("scripts.toggleButton");
    case "workflows": return t("workflows.panel.openPanel");
    case "terminal": return t("workspaceHeader.tabTerminal");
    case "agent": return t("workspaceHeader.tabAgent");
    case "plugin": return t("workspaceHeader.sidePlugin");
  }
}

function sidePaneTabIcon(tab: SidePaneTabKind): Parameters<typeof Icon>[0]["name"] {
  switch (tab) {
    case "files": return "files";
    case "changes": return "file-diff";
    case "branches": return "git-branch";
    case "forge": return "git-pull-request";
    case "scripts": return "flask-conical";
    case "workflows": return "activity";
    case "terminal": return "terminal";
    case "agent": return "bot";
    case "plugin": return "blocks";
  }
}

export interface WorkspaceTabHistory {
  tabs: WorkspaceTabItem[];
  closed: WorkspaceTabItem[];
  activeId: string;
}

function findRestorableDraftIdForWorkspace(workspaceId: string): string | null {
  try {
    const raw = draftStore.serialize();
    const parsed = JSON.parse(raw) as Record<
      string,
      { text?: unknown; attachments?: unknown; updatedAt?: unknown }
    >;
    const prefix = `${workspaceId}::`;
    let bestId: string | null = null;
    let bestUpdatedAt = -1;
    for (const [fullKey, entry] of Object.entries(parsed)) {
      if (!fullKey.startsWith(prefix) || !entry || typeof entry !== "object") continue;
      const draftId = fullKey.slice(prefix.length);
      if (draftId !== "draft" && !draftId.startsWith("draft:")) continue;
      const text = typeof entry.text === "string" ? entry.text : "";
      const atts = Array.isArray(entry.attachments) ? entry.attachments : [];
      if (text.trim().length === 0 && atts.length === 0) continue;
      if (draftId === "draft") {
        return "draft";
      }
      const updatedAt = typeof entry.updatedAt === "number" ? entry.updatedAt : 0;
      if (updatedAt > bestUpdatedAt) {
        bestUpdatedAt = updatedAt;
        bestId = draftId;
      }
    }
    return bestId;
  } catch {
    return null;
  }
}

export function closeWorkspaceTabState(
  state: WorkspaceTabHistory,
  tabId: string,
): WorkspaceTabHistory {
  const index = state.tabs.findIndex((tab) => tab.id === tabId);
  if (index < 0) return state;
  const removed = state.tabs[index];
  if (!removed) return state;
  const tabs = state.tabs.filter((tab) => tab.id !== tabId);
  return {
    tabs,
    closed: [removed, ...state.closed].slice(0, 12),
    activeId:
      state.activeId === tabId
        ? tabs[Math.min(index, tabs.length - 1)]?.id ?? ""
        : state.activeId,
  };
}

export function reopenWorkspaceTabState(
  state: WorkspaceTabHistory,
): WorkspaceTabHistory {
  const [tab, ...closed] = state.closed;
  if (!tab) return state;
  const existing = state.tabs.find((item) => item.id === tab.id);
  return {
    tabs: existing ? state.tabs : [...state.tabs, tab],
    closed,
    activeId: existing?.id ?? tab.id,
  };
}

export interface WorkspaceShortcutActions {
  splitActiveSide(): void;
  splitTerminalSide(): void;
  openTerminal(): void;
  showNewTabMenu(): void;
  newAgent(): Promise<void>;
  openBrowser(): void;
  openEditor(path?: string): void;
  openDiff(): void;
  closeTab(): void;
  reopenTab(): void;
  selectTab(index: number, relative?: boolean): void;
  activeComposer(): RichComposerHandle | undefined;
  tabCount(): number;
  hasClosedTab(): boolean;
}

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
  /** Optional existing terminal ID to attach/focus directly (STD-05 / SPC-07). */
  initialTerminalId?: string;
  /** Reports the live `DockAreaRef` and split helpers back to `AppShell` (SPC-04). */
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

// Per-workspace tab, dock layout, & side-pane state persisted in memory across workspace switches.
const tabsByWorkspace = signal<Record<string, WorkspaceTabItem[]>>({});
const activeTabByWorkspace = signal<Record<string, string>>({});
const closedTabsByWorkspace = signal<Record<string, WorkspaceTabItem[]>>({});
const dockLayoutByWorkspace = signal<Record<string, DockAreaLayout>>({});
const sidePaneOpenSignal = signal(false);
const sidePaneSizeSignal = signal(360);
const sidePaneTabSignal = signal<SidePaneTabKind>("changes");
const DEFAULT_SIDE_DOCK_LAYOUT: DockAreaLayout = {
  center: {
    type: "split",
    id: 100,
    axis: "horizontal",
    children: [
      {
        type: "tabs",
        id: 101,
        panels: ["files", "changes"],
        activeIndex: 1,
      },
    ],
  },
};
const sideDockLayoutSignal = signal<DockAreaLayout>(DEFAULT_SIDE_DOCK_LAYOUT);
const sideDockLayoutByWorkspace = signal<Record<string, DockAreaLayout>>({});
const sidePaneTabByWorkspace = signal<Record<string, SidePaneTabKind>>({});
const sidePaneOpenByWorkspace = signal<Record<string, boolean>>({});
const selectedExplorerPluginPanelByWorkspace = signal<
  Record<string, { readonly pluginId: string; readonly panelId: string }>
>({});
let activeSideDockWorkspaceKey: string | null = null;
let activeSideDockRef: DockAreaRef | null = null;

function getActiveSideDockPanel(node: DockNode | null | undefined): SidePaneTabKind | null {
  if (!node) return null;
  if (node.type === "tabs") {
    const panel = node.panels[node.activeIndex ?? 0];
    return SIDE_PANE_TAB_IDS.includes(panel as SidePaneTabKind)
      ? (panel as SidePaneTabKind)
      : null;
  }
  for (const child of node.children) {
    const found = getActiveSideDockPanel(child);
    if (found) return found;
  }
  return null;
}

function setActiveWorkspaceSideDock(key: string): void {
  if (activeSideDockWorkspaceKey === key) return;
  activeSideDockWorkspaceKey = key;
  const layout = sideDockLayoutByWorkspace()[key] ?? DEFAULT_SIDE_DOCK_LAYOUT;
  const tab = sidePaneTabByWorkspace()[key] ?? "changes";
  const open = sidePaneOpenByWorkspace()[key] ?? false;
  sideDockLayoutByWorkspace.update((prev) => prev[key] ? prev : { ...prev, [key]: layout });
  sidePaneTabByWorkspace.update((prev) => prev[key] ? prev : { ...prev, [key]: tab });
  sidePaneOpenByWorkspace.update((prev) => prev[key] === undefined ? { ...prev, [key]: open } : prev);
  sideDockLayoutSignal.set(layout);
  sidePaneTabSignal.set(tab);
  sidePaneOpenSignal.set(open);
}

function persistSideDockLayout(layout: DockAreaLayout, workspaceKey = activeSideDockWorkspaceKey): void {
  if (!workspaceKey) return;
  sideDockLayoutByWorkspace.update((prev) => ({ ...prev, [workspaceKey]: layout }));
  if (workspaceKey === activeSideDockWorkspaceKey) sideDockLayoutSignal.set(layout);
}

function activateSideDockPanel(node: DockNode, panel: SidePaneTabKind): DockNode {
  if (node.type === "tabs") {
    const activeIndex = node.panels.indexOf(panel);
    return activeIndex >= 0 ? { ...node, activeIndex } : node;
  }
  return { ...node, children: node.children.map((child) => activateSideDockPanel(child, panel)) };
}

function activateSideDockLayout(layout: DockAreaLayout, panel: SidePaneTabKind): DockAreaLayout {
  return layout.center ? { ...layout, center: activateSideDockPanel(layout.center, panel) } : layout;
}

function sideDockHasActivePanel(node: DockNode | null | undefined, panel: SidePaneTabKind): boolean {
  if (!node) return false;
  if (node.type === "tabs") return node.panels[node.activeIndex ?? 0] === panel;
  return node.children.some((child) => sideDockHasActivePanel(child, panel));
}

function sideDockContainsPanel(node: DockNode | null | undefined, panel: SidePaneTabKind): boolean {
  if (!node) return false;
  if (node.type === "tabs") return node.panels.includes(panel);
  return node.children.some((child) => sideDockContainsPanel(child, panel));
}

function addSideDockPanelToLayout(layout: DockAreaLayout, panel: SidePaneTabKind): DockAreaLayout {
  const center = layout.center;
  if (!center || sideDockContainsPanel(center, panel)) return layout;

  const target = sidePaneTabSignal();
  let added = false;
  const addToGroup = (node: DockNode, targetOnly: boolean): DockNode => {
    if (node.type === "tabs") {
      if (added || (targetOnly && !node.panels.includes(target))) return node;
      added = true;
      return { ...node, panels: [...node.panels, panel], activeIndex: node.panels.length };
    }
    return { ...node, children: node.children.map((child) => addToGroup(child, targetOnly)) };
  };

  let nextCenter = addToGroup(center, true);
  if (!added) nextCenter = addToGroup(center, false);
  return added ? { ...layout, center: nextCenter } : layout;
}

function setSidePaneTab(tab: SidePaneTabKind, workspaceKey = activeSideDockWorkspaceKey): void {
  if (!workspaceKey) return;
  sidePaneTabByWorkspace.update((prev) => ({ ...prev, [workspaceKey]: tab }));
  if (workspaceKey === activeSideDockWorkspaceKey) sidePaneTabSignal.set(tab);
}

export function toggleWorkspaceSidePane(): void {
  const open = !sidePaneOpenSignal();
  sidePaneOpenSignal.set(open);
  if (activeSideDockWorkspaceKey) {
    sidePaneOpenByWorkspace.update((prev) => ({ ...prev, [activeSideDockWorkspaceKey as string]: open }));
  }
}

export function setWorkspaceSidePaneOpen(open: boolean): void {
  sidePaneOpenSignal.set(open);
  if (activeSideDockWorkspaceKey) {
    sidePaneOpenByWorkspace.update((prev) => ({ ...prev, [activeSideDockWorkspaceKey as string]: open }));
  }
}

export function openWorkspaceSidePaneTab(tab: SidePaneTabKind): void {
  const nextLayout = activateSideDockLayout(addSideDockPanelToLayout(sideDockLayoutSignal(), tab), tab);
  batch(() => {
    persistSideDockLayout(nextLayout);
    setSidePaneTab(tab);
    setWorkspaceSidePaneOpen(true);
  });
  activeSideDockRef?.selectPanel(tab);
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
function shortcutLabelFor(commandId: string, fallbackShortcut?: string): string | undefined {
  const def = commandBus.getCommand(commandId);
  const raw = (def ? commandBus.effectiveShortcut(def) : undefined) ?? fallbackShortcut;
  return formatShortcutLabel(raw);
}

function mapChangeSectionToDiffSection(
  section: string | undefined,
): "staged" | "unstaged" | "untracked" | "committed" | undefined {
  if (
    section === "staged" ||
    section === "unstaged" ||
    section === "untracked" ||
    section === "committed"
  ) {
    return section;
  }
  if (section === "conflicts") return "unstaged";
  return undefined;
}

export function WorkspaceScreen(props: WorkspaceScreenProps): JSX.Element {
  const wsKey = () => `${props.workspace.hostId}:${props.workspace.workspaceId}`;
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
  const headerPopoverOpenKey = signal<string | null>(null);
  const agentMetaById = signal<
    Record<string, { title?: string; provider?: string; running?: boolean }>
  >({});

  let disposed = false;
  const newTabMenuOpen = signal(false);
  const newTabMenuPos = signal<{ left: number; top: number }>({ left: 16, top: 40 });
  const newTabArchivedPage = signal(false);
  let rootRef: ViewRef | null = null;
  let newTabAnchorRef: ViewRef | null = null;
  let menuSurfaceRef: ViewRef | null = null;
  let popNewTabOverlay: (() => void) | null = null;
  let newTabMenuTimer: ReturnType<typeof setTimeout> | null = null;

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
    const hostId = props.workspace.hostId;
    const workspaceId = props.workspace.workspaceId;
    void refreshArchivedAgents(hostId, workspaceId);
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
  let hydratedKey = "";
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
  const suspendingHandlesForArchive = signal(false);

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
    // Hold guard across async native DockArea layout reconciliation frames until
    // `onPanelActiveChange(targetId, true)` confirms or the short window expires.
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
        untracked(() => activeTabByWorkspace()[key]) === targetId &&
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
        untracked(() => activeTabByWorkspace()[key]) === targetId &&
        (!promotingTabGuard || promotingTabGuard.seq === guardSeq)
      ) {
        dockRef?.selectPanel(targetId);
      }
    }, 32);
  };
  const gitStatus = signal<CheckoutStatusSummary>(EMPTY_CHECKOUT_STATUS);
  const pendingGitActionId = signal<GitActionId | null>(null);
  let gitRefreshSeq = 0;

  const refreshHeaderGitStatus = async (forceRefresh = false): Promise<void> => {
    if (suspendingHandlesForArchive()) return;
    const seq = ++gitRefreshSeq;
    const hostId = props.workspace.hostId;
    const cwd = props.workspace.cwd;
    if (!cwd) {
      gitStatus.set(EMPTY_CHECKOUT_STATUS);
      return;
    }
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(hostId);
      const raw = forceRefresh ? await api.checkoutRefresh(cwd) : await api.checkoutStatus(cwd);
      if (!disposed && seq === gitRefreshSeq) {
        if (raw && typeof raw === "object" && !Array.isArray(raw)) {
          setGitStatus(resolveServerId(), cwd, raw as Record<string, unknown>);
        }
        gitStatus.set(parseCheckoutStatus(raw));
      }
    } catch {
      // Offline host or non-git workspace.
    } finally {
      api?.dispose();
    }
  };

  const runHeaderGitAction = async (
    actionId: GitActionId,
    successMessage: string,
    op: (api: HostApi) => Promise<unknown>,
  ): Promise<void> => {
    if (pendingGitActionId()) return;
    pendingGitActionId.set(actionId);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(props.workspace.hostId);
      const res = await op(api);
      const parsed = parseCheckoutStatus(res);
      if (!disposed) {
        if (parsed.isGit) gitStatus.set(parsed);
        else await refreshHeaderGitStatus(true);
        setShellStatusBanner(successMessage);
      }
    } catch (err) {
      if (!disposed) {
        setShellStatusBanner(String(err));
      }
    } finally {
      if (!disposed) {
        pendingGitActionId.set(null);
      }
      api?.dispose();
    }
  };

  const headerGitActions = () => {
    const st = gitStatus();
    if (!st.isGit) return [];
    const snapshot: GitPolicySnapshot = {
      dirty: st.isDirty,
      staged: st.staged.length > 0,
      ahead: st.aheadOfOrigin ?? 0,
      behind: st.behindOfOrigin ?? 0,
      hasUpstream: Boolean(st.upstream),
      managedWorktree: props.workspace.kind === "worktree",
      pullRequest: "none",
      autoMerge: "off",
    };
    return buildGitActions(snapshot, {
      commit: () =>
        runHeaderGitAction(
          "commit",
          t("workspace.git.actions.commit.success"),
          (api) => api.checkoutCommit(props.workspace.cwd, null, true),
        ),
      pull: () =>
        runHeaderGitAction(
          "pull",
          t("workspace.git.actions.pull.success"),
          (api) => api.checkoutPull(props.workspace.cwd),
        ),
      push: () =>
        runHeaderGitAction(
          "push",
          t("workspace.git.actions.push.success"),
          (api) => api.checkoutPush(props.workspace.cwd),
        ),
      "pull-and-push": () =>
        runHeaderGitAction(
          "pull-and-push",
          t("workspace.git.actions.sync.success"),
          async (api) => {
            await api.checkoutPull(props.workspace.cwd);
            return api.checkoutPush(props.workspace.cwd);
          },
        ),
      "merge-branch": () =>
        openUtilityTab("branches", t("shell.dock.branchesTab")),
      "merge-from-base": () =>
        runHeaderGitAction(
          "merge-from-base",
          t("workspace.git.actions.mergeFromBase.success"),
          (api) =>
            api.checkoutMergeFromBase(
              props.workspace.cwd,
              st.defaultBranch ?? null,
            ),
        ),
      pr: () => openUtilityTab("forge", t("shell.dock.forgeTab")),
      "archive-workspace": props.onArchiveWorkspace
        ? () => { void triggerArchiveWorkspace(props.workspace); }
        : undefined,
    });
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

  const currentDockLayout = (): DockAreaLayout => {
    const key = wsKey();
    const existing = dockLayoutByWorkspace()[key];
    if (existing) return existing;
    return buildSingleGroupLayout(currentTabs(), activeTabId());
  };

  const syncDockLayout = (key: string, tabs: WorkspaceTabItem[], activeId: string) => {
    dockLayoutByWorkspace.update((prev) => ({
      ...prev,
      [key]: reconcileDockLayout(
        prev[key],
        tabs.map((item) => item.id),
        activeId,
      ),
    }));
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
    };
    const key = wsKey();
    const prevTabs = untracked(() => tabsByWorkspace()[key] ?? []);
    const existingLayout = untracked(() => dockLayoutByWorkspace()[key]);
    const targetGroupId =
      findDockGroupIdForPanel(existingLayout?.center, current.id) ??
      findFirstDockGroupId(existingLayout?.center) ??
      2;
    const next = [...prevTabs, newTab];
    const nextLayout = splitDockLayoutTree(
      existingLayout,
      prevTabs,
      targetGroupId,
      id,
      "right",
    );
    batch(() => {
      tabsByWorkspace.update((prev) => ({ ...prev, [key]: next }));
      activeTabByWorkspace.update((prev) => ({ ...prev, [key]: id }));
      dockLayoutByWorkspace.update((prev) => ({ ...prev, [key]: nextLayout }));
    });
  };

  const splitTerminalSide = () => {
    openTerminalTab(undefined, undefined, "right");
  };

  const prevEditorSaveCandidate = commandBus.getCommand(COMMAND_IDS.editorSave);
  const prevEditorSaveCommand =
    prevEditorSaveCandidate && !workspaceEditorSaveDefs.has(prevEditorSaveCandidate)
      ? prevEditorSaveCandidate
      : undefined;
  const workspaceEditorSaveDef = {
    id: COMMAND_IDS.editorSave,
    label: () => t("shortcutsV23.editorSave"),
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
    if (activeSideDockRef === localSideDockRef) {
      activeSideDockRef = null;
    }
    localSideDockRef = null;
    props.onDockRefChange?.(null, null);
  });

  const currentTabs = (): WorkspaceTabItem[] => tabsByWorkspace()[wsKey()] ?? [];
  const showEmptyFocusExitBar = computed(
    () => Boolean(props.focusMode) && currentTabs().length === 0,
  );
  const showLoadingEmptyOverlay = computed(
    () => loadingAgents() && currentTabs().length === 0,
  );
  const currentClosedTabs = (): WorkspaceTabItem[] =>
    closedTabsByWorkspace()[wsKey()] ?? [];

  const setTabsForCurrent = (next: WorkspaceTabItem[], activeId?: string) => {
    const key = wsKey();
    const resolvedActive = activeId !== undefined ? activeId : activeTabByWorkspace()[key] ?? next[0]?.id ?? "";
    batch(() => {
      tabsByWorkspace.update((prev) => ({ ...prev, [key]: next }));
      if (activeId !== undefined) {
        activeTabByWorkspace.update((prev) => ({ ...prev, [key]: activeId }));
      }
      syncDockLayout(key, next, resolvedActive);
    });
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
    const key = wsKey();
    const existing = currentTabs();
    const found = existing.find((tItem) => tItem.id === tab.id);
    const targetId = found ? found.id : tab.id;
    const guardSeq = armPromotingTabGuard(key, targetId);
    if (found) {
      batch(() => {
        activeTabByWorkspace.update((prev) => ({ ...prev, [key]: found.id }));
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
    const existing = tabsByWorkspace()[key] ?? [];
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
        closed: closedTabsByWorkspace()[key] ?? [],
        activeId: activeTabId(),
      },
      tabId,
    );
    closedTabsByWorkspace.update((prev) => ({ ...prev, [key]: history.closed }));
    setTabsForCurrent(history.tabs, history.activeId);
  };

  const reopenClosedTab = () => {
    const key = wsKey();
    const closed = closedTabsByWorkspace()[key] ?? [];
    if (closed.length === 0) return;
    const history = reopenWorkspaceTabState({
      tabs: tabsByWorkspace()[key] ?? [],
      closed,
      activeId: activeTabId(),
    });
    closedTabsByWorkspace.update((prev) => ({ ...prev, [key]: history.closed }));
    setTabsForCurrent(history.tabs, history.activeId);
  };

  const closeTabsMatching = (predicate: (tab: WorkspaceTabItem, index: number) => boolean) => {
    const key = wsKey();
    const existing = tabsByWorkspace()[key] ?? [];
    const removed: WorkspaceTabItem[] = [];
    const kept: WorkspaceTabItem[] = [];
    existing.forEach((tab, idx) => {
      if (predicate(tab, idx)) removed.push(tab);
      else kept.push(tab);
    });
    if (removed.length === 0) return;
    const prevClosed = closedTabsByWorkspace()[key] ?? [];
    const nextClosed = [...removed.reverse(), ...prevClosed].slice(0, 12);
    closedTabsByWorkspace.update((prev) => ({ ...prev, [key]: nextClosed }));
    const curActive = activeTabId();
    const nextActive = kept.some((tItem) => tItem.id === curActive)
      ? curActive
      : kept[0]?.id ?? "";
    setTabsForCurrent(kept, nextActive);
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

  const submitTabRename = async (nextTitle: string) => {
    const target = renamingTab();
    if (!target) return;
    const key = wsKey();
    const tab = (tabsByWorkspace()[key] ?? []).find((item) => item.id === target.id);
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
      tabsByWorkspace.update((prev) => ({
        ...prev,
        [key]: (prev[key] ?? []).map((item) =>
          item.id === target.id ? { ...item, title: nextTitle } : item,
        ),
      }));
    } finally {
      api?.dispose();
    }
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

  const replaceTabInPlace = (oldTabId: string, nextTab: WorkspaceTabItem) => {
    const key = wsKey();
    const prevTabs = untracked(() => tabsByWorkspace()[key] ?? []);
    const prevLayout = untracked(() => dockLayoutByWorkspace()[key]);
    const prevActive = untracked(
      () => activeTabByWorkspace()[key] ?? prevTabs[0]?.id ?? "",
    );
    const res = replaceWorkspaceTabInPlaceState(
      { tabs: prevTabs, layout: prevLayout, activeId: prevActive },
      oldTabId,
      nextTab,
    );
    const guardSeq = res.wasActive ? armPromotingTabGuard(key, nextTab.id) : 0;
    batch(() => {
      tabsByWorkspace.update((prev) => ({ ...prev, [key]: res.tabs }));
      activeTabByWorkspace.update((prev) => ({ ...prev, [key]: res.activeId }));
      dockLayoutByWorkspace.update((prev) => ({ ...prev, [key]: res.layout }));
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
    const id = nextDraftTabId();
    pushOrFocusTab({
      id,
      kind: "draft",
      title: t("workspaceHeader.newAgentDraftTitle"),
      providerId: initial?.providerId,
      modelId: initial?.modelId,
      modeId: initial?.modeId ?? null,
      thinkingId: initial?.thinkingId ?? null,
      providerOptions: initial?.providerOptions,
    });
  };

  const archiveAgentById = async (agentId: string): Promise<boolean> => {
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(props.workspace.hostId);
      const tab = currentTabs().find(
        (item): item is Extract<WorkspaceTabItem, { kind: "agent" }> =>
          item.kind === "agent" && item.agentId === agentId,
      );
      await api.rawRpc(
        { type: "archive_agent_request", agentId },
        false,
        10_000,
      );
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

  const createNewAgentTab = async (preferredProvider?: string) => {
    openDraftAgentTab(preferredProvider ? { providerId: preferredProvider } : undefined);
  };

  const openTerminalTab = (
    opts?: {
      terminalId?: string;
      profileId?: string;
      title?: string;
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
        activeTabByWorkspace.update((prev) => ({ ...prev, [key]: bound.id }));
        selectPanelAcrossCommit(key, bound.id, guardSeq);
        return;
      }
    }
    const id = opts?.terminalId
      ? `terminal:${opts.terminalId}`
      : `terminal:new:${Date.now()}:${++nextTerminalSeq}`;
    const tab: WorkspaceTabItem = {
      id,
      kind: "terminal",
      title: opts?.title ?? t("terminal.title"),
      terminalId: opts?.terminalId,
      terminalIds: opts?.terminalId ? [opts.terminalId] : undefined,
      profileId: opts?.profileId,
      autoCreateCommand: opts?.autoCreateCommand,
      autoCreateArgs: opts?.autoCreateArgs,
    };
    const key = wsKey();
    const anchorId = untracked(() => activeTabId());
    const existingLayout = untracked(() => dockLayoutByWorkspace()[key]);
    const targetGroupId =
      (anchorId ? findDockGroupIdForPanel(existingLayout?.center, anchorId) : null) ??
      findFirstDockGroupId(existingLayout?.center) ??
      2;
    const next = [...existing, tab];
    if (opts?.preserveActive && anchorId) {
      batch(() => {
        tabsByWorkspace.update((prev) => ({ ...prev, [key]: next }));
        syncDockLayout(key, next, anchorId);
      });
      return;
    }
    const guardSeq = armPromotingTabGuard(key, id);
    batch(() => {
      tabsByWorkspace.update((prev) => ({ ...prev, [key]: next }));
      activeTabByWorkspace.update((prev) => ({ ...prev, [key]: id }));
      if (splitPlacement) {
        const nextLayout = splitDockLayoutTree(
          existingLayout,
          existing,
          targetGroupId,
          id,
          splitPlacement,
        );
        dockLayoutByWorkspace.update((prev) => ({ ...prev, [key]: nextLayout }));
      } else {
        syncDockLayout(key, next, id);
      }
    });
    selectPanelAcrossCommit(key, id, guardSeq);
  };

  const updateTerminalTabTitle = (tabId: string, title: string) => {
    const trimmed = title.trim();
    if (!trimmed) return;
    const key = wsKey();
    tabsByWorkspace.update((prev) => {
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

  const bindTerminalTabIdentity = (tabId: string, terminalId: string, title?: string) => {
    const key = wsKey();
    tabsByWorkspace.update((prev) => {
      const list = prev[key] ?? [];
      let changed = false;
      const updated = list.map((item) => {
        if (item.id === tabId && item.kind === "terminal") {
          const knownIds =
            item.terminalIds ?? (item.terminalId ? [item.terminalId] : []);
          const nextIds = knownIds.includes(terminalId)
            ? knownIds
            : [...knownIds, terminalId];
          const nextTitle =
            title && title.trim().length > 0 ? title : item.title;
          if (
            item.terminalId === terminalId &&
            item.title === nextTitle &&
            nextIds === knownIds
          ) {
            return item;
          }
          changed = true;
          return {
            ...item,
            terminalId,
            terminalIds: nextIds,
            title: nextTitle,
          };
        }
        return item;
      });
      return changed ? { ...prev, [key]: updated } : prev;
    });
  };

  const targetReviewAgentId = (): string | undefined => {
    const cur = activeTab();
    if (cur && cur.kind === "agent" && cur.agentId) return cur.agentId;
    const firstAgent = currentTabs().find(
      (item): item is Extract<WorkspaceTabItem, { kind: "agent" }> =>
        item.kind === "agent" && item.agentId.length > 0,
    );
    return firstAgent?.agentId;
  };

  const reviewAgentTargets = () =>
    currentTabs()
      .filter((item): item is Extract<WorkspaceTabItem, { kind: "agent" }> => item.kind === "agent" && item.agentId.length > 0)
      .map((item) => ({ value: item.agentId, title: item.title }));

  const handleDirectSendReview = async (bundle: PackagedReviewBundle): Promise<void> => {
    const agentId = targetReviewAgentId();
    if (!agentId) {
      setShellStatusBanner(t("workspaceHeader.noAgentPanel"));
      return;
    }
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(props.workspace.hostId);
      await api.sendPrompt(agentId, {
        text: bundle.markdown,
        clientMessageId: generateIdempotencyKey(),
        attachments: toDaemonAttachments([bundle.attachment]),
      });
      activeTabByWorkspace.update((prev) => ({ ...prev, [wsKey()]: `agent:${agentId}` }));
      dockRef?.selectPanel(`agent:${agentId}`);
    } catch (err) {
      setShellStatusBanner(String(err));
    } finally {
      api?.dispose();
    }
  };

  const handleLoadDiffEntryOnDemand = async (
    entry: DiffEntryDto,
  ): Promise<LoadedDiffEntryResult | null> => {
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(props.workspace.hostId);
      const override = getDiffCompareOverride(props.workspace.workspaceId);
      const snap = await api.checkoutDiffGet(props.workspace.cwd, {
        mode: override?.mode ?? "working_tree",
      });
      const body = snap.files.find((f) => f.path === entry.path);
      if (body) return { body };
      if (entry.content !== "binary") {
        const read = await api.fileExplorerRead(
          props.workspace.cwd,
          entry.path,
          false,
          1024 * 1024,
          null,
        );
        if (typeof read.content === "string") {
          return { newValue: read.content, oldValue: "" };
        }
      }
      return null;
    } catch {
      return null;
    } finally {
      api?.dispose();
    }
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

  const pinEditorTab = (tabId: string) => {
    const key = wsKey();
    tabsByWorkspace.update((prev) => {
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
      (panel.locations.includes("workspace")
        ? "workspace"
        : panel.locations[0] ?? "workspace");

    if (location === "explorer") {
      selectedExplorerPluginPanelByWorkspace.update((prev) => ({
        ...prev,
        [key]: { pluginId: panel.pluginId, panelId: panel.id },
      }));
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
          req.params && typeof req.params.filePath === "string"
            ? req.params.filePath
            : undefined;
        openPluginPanel(panel, {
          location: rawLocation,
          filePath,
          rawParams: req.params,
        });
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
      const existingEditor = untracked(() =>
        currentTabs().find((item) => item.kind === "editor"),
      );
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
        activeTabByWorkspace.update((prev) => ({ ...prev, [key]: found.id }));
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
            layout: untracked(() => dockLayoutByWorkspace()[key]),
            activeId: untracked(() => activeTabId()),
          },
          previewTab.id,
          nextTab,
        );
        const guardSeq = armPromotingTabGuard(key, nextTab.id);
        batch(() => {
          tabsByWorkspace.update((prev) => ({ ...prev, [key]: replaced.tabs }));
          activeTabByWorkspace.update((prev) => ({ ...prev, [key]: nextTab.id }));
          dockLayoutByWorkspace.update((prev) => ({ ...prev, [key]: replaced.layout }));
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
    void refreshHeaderGitStatus(true);
  };

  const activeDraftTabId = (): string => {
    const cur = activeTab();
    if (cur && cur.kind === "draft") return cur.id;
    const firstDraft = currentTabs().find((item) => item.kind === "draft");
    return firstDraft?.id ?? "draft";
  };

  const handleDiffSendToComposer = async (handoff: DiffComposerHandoff): Promise<void> => {
    const key = wsKey();
    if (!handoff.isDraftTarget) {
      const agentTabId = `agent:${handoff.targetId}`;
      const agentTab = currentTabs().find((item) => item.id === agentTabId);
      if (agentTab) {
        pushOrFocusTab(agentTab);
      }
      const handle = composers().get(`${key}:${agentTabId}`);
      await handle?.reloadDraft();
      handle?.focus();
      return;
    }

    const existingDraft =
      currentTabs().find((item) => item.kind === "draft" && item.id === handoff.targetId) ??
      currentTabs().find((item) => item.kind === "draft");
    if (existingDraft) {
      const dstKey = makeDraftKey(handoff.workspaceId, existingDraft.id);
      const existingAtts = draftStore.getDraft(dstKey).attachments;
      if (!existingAtts.some((a) => a.id === handoff.attachment.id)) {
        draftStore.setAttachments(dstKey, [...existingAtts, handoff.attachment]);
        void draftStore.persistToStorage();
      }
      pushOrFocusTab(existingDraft);
      const handle = composers().get(`${key}:${existingDraft.id}`);
      await handle?.reloadDraft();
      handle?.focus();
      return;
    }

    const newId = nextDraftTabId();
    const srcKey = makeDraftKey(handoff.workspaceId, handoff.targetId);
    const dstKey = makeDraftKey(handoff.workspaceId, newId);
    const srcAtts = draftStore.getDraft(srcKey).attachments;
    const merged = srcAtts.some((a) => a.id === handoff.attachment.id)
      ? srcAtts
      : [...srcAtts, handoff.attachment];
    draftStore.setAttachments(dstKey, merged);
    void draftStore.persistToStorage();
    pushOrFocusTab({
      id: newId,
      kind: "draft",
      title: t("workspaceHeader.newAgentDraftTitle"),
    });
    queueMicrotask(() => {
      if (disposed) return;
      const handle = composers().get(`${key}:${newId}`);
      void handle?.reloadDraft();
      handle?.focus();
    });
  };

  const resolveComposerTargetTab = () => {
    const cur = activeTab();
    const tabs = currentTabs();
    return (
      (cur && (cur.kind === "agent" || cur.kind === "draft") ? cur : undefined) ??
      tabs.find((item) => item.kind === "agent") ??
      tabs.find((item) => item.kind === "draft")
    );
  };

  const handleBrowserAnnotateElement = (payload: { url: string; comment: string }) => {
    const safeUrl = payload.url.trim().replace(/"/g, "&quot;");
    const body = payload.comment.trim();
    const snippet = body
      ? `<browser-element url="${safeUrl}">\n${body}\n</browser-element>\n`
      : `<browser-element url="${safeUrl}" />\n`;
    const key = wsKey();
    const cur = activeTab();
    const targetTab = resolveComposerTargetTab();
    if (targetTab) {
      const handle = composers().get(`${key}:${targetTab.id}`);
      if (handle) {
        if (cur?.id !== targetTab.id) {
          pushOrFocusTab(targetTab);
        }
        handle.pasteText(snippet);
        handle.focus();
        return;
      }
      const targetDraftId =
        targetTab.kind === "agent" ? (targetTab.agentId ?? targetTab.id) : targetTab.id;
      const dstKey = makeDraftKey(props.workspace.workspaceId, targetDraftId);
      const prevText = draftStore.getDraft(dstKey).text;
      const nextText = prevText
        ? `${prevText}${prevText.endsWith("\n") ? "" : "\n"}${snippet}`
        : snippet;
      draftStore.updateDraft(dstKey, { text: nextText });
      void draftStore.persistToStorage();
      pushOrFocusTab(targetTab);
      queueMicrotask(() => {
        if (disposed) return;
        const mounted = composers().get(`${key}:${targetTab.id}`);
        void mounted?.reloadDraft();
        mounted?.focus();
      });
      return;
    }
    const newId = nextDraftTabId();
    const draftKey = makeDraftKey(props.workspace.workspaceId, newId);
    const prevText = draftStore.getDraft(draftKey).text;
    const nextText = prevText
      ? `${prevText}${prevText.endsWith("\n") ? "" : "\n"}${snippet}`
      : snippet;
    draftStore.updateDraft(draftKey, { text: nextText });
    void draftStore.persistToStorage();
    pushOrFocusTab({
      id: newId,
      kind: "draft",
      title: t("workspaceHeader.newAgentDraftTitle"),
    });
    queueMicrotask(() => {
      if (disposed) return;
      const handle = composers().get(`${key}:${newId}`);
      void handle?.reloadDraft();
      handle?.focus();
    });
  };

  const handleBrowserScreenshotCaptured = (payload: {
    url: string;
    dataBase64: string;
    mimeType: string;
  }) => {
    const safeMime = payload.mimeType.trim().toLowerCase() || "image/png";
    const sizeBytes = (() => {
      try {
        return decodeBase64ToBytes(payload.dataBase64).byteLength;
      } catch {
        return Math.floor((payload.dataBase64.length * 3) / 4);
      }
    })();
    const dataUrl = buildSafeImageDataUrl(safeMime, payload.dataBase64);
    const ext = safeMime.split("/")[1] ?? "png";
    const now = Date.now();
    const attachment: ComposerAttachment = {
      id: `browser_shot_${now}_${Math.floor(Math.random() * 10_000)}`,
      kind: "image",
      label: `screenshot-${now}.${ext}`,
      mimeType: safeMime,
      sizeBytes,
      status: "ready",
      ...(dataUrl ? { dataUrl } : {}),
      metadata: {
        source: "browser_screenshot",
        url: payload.url,
      },
    };
    const key = wsKey();
    const targetTab = resolveComposerTargetTab();
    if (targetTab) {
      const targetDraftId =
        targetTab.kind === "agent" ? (targetTab.agentId ?? targetTab.id) : targetTab.id;
      const dstKey = makeDraftKey(props.workspace.workspaceId, targetDraftId);
      const existingAtts = draftStore.getDraft(dstKey).attachments;
      draftStore.setAttachments(dstKey, [...existingAtts, attachment]);
      void draftStore.persistToStorage();
      pushOrFocusTab(targetTab);
      const handle = composers().get(`${key}:${targetTab.id}`);
      if (handle) {
        void handle.reloadDraft();
        handle.focus();
      } else {
        queueMicrotask(() => {
          if (disposed) return;
          const mounted = composers().get(`${key}:${targetTab.id}`);
          void mounted?.reloadDraft();
          mounted?.focus();
        });
      }
      return;
    }
    const newId = nextDraftTabId();
    const dstKey = makeDraftKey(props.workspace.workspaceId, newId);
    draftStore.setAttachments(dstKey, [attachment]);
    void draftStore.persistToStorage();
    pushOrFocusTab({
      id: newId,
      kind: "draft",
      title: t("workspaceHeader.newAgentDraftTitle"),
    });
    queueMicrotask(() => {
      if (disposed) return;
      const handle = composers().get(`${key}:${newId}`);
      void handle?.reloadDraft();
      handle?.focus();
    });
  };

  const injectPathMentionToComposer = (rawPath: string) => {
    const norm = rawPath
      .trim()
      .replace(/\\/g, "/")
      .replace(/^(?:\.\/)+/, "")
      .replace(/^\/+/, "");
    if (!norm) return;
    const token = `@${norm} `;
    const key = wsKey();
    const cur = activeTab();
    const tabs = currentTabs();
    const targetTab =
      (cur && (cur.kind === "agent" || cur.kind === "draft") ? cur : undefined) ??
      tabs.find((item) => item.kind === "agent") ??
      tabs.find((item) => item.kind === "draft");
    if (targetTab) {
      const handle = composers().get(`${key}:${targetTab.id}`);
      if (handle) {
        if (cur?.id !== targetTab.id) {
          pushOrFocusTab(targetTab);
        }
        handle.pasteText(token);
        handle.focus();
        return;
      }
    }
    const newId = nextDraftTabId();
    const draftKey = makeDraftKey(props.workspace.workspaceId, newId);
    const prevText = draftStore.getDraft(draftKey).text;
    const nextText = prevText
      ? `${prevText}${prevText.endsWith(" ") ? "" : " "}${token}`
      : token;
    draftStore.updateDraft(draftKey, { text: nextText });
    void draftStore.persistToStorage();
    pushOrFocusTab({
      id: newId,
      kind: "draft",
      title: t("workspaceHeader.newAgentDraftTitle"),
    });
    queueMicrotask(() => {
      if (disposed) return;
      const handle = composers().get(`${key}:${newId}`);
      void handle?.reloadDraft();
      handle?.focus();
    });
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

  const isConnectedLocalHost = (): boolean => {
    const liveHost = hostsMirror().find((entry) => entry.hostId === props.workspace.hostId);
    const host =
      liveHost ??
      HostRuntime.listHosts().find((entry) => entry.hostId === props.workspace.hostId);
    return canHostUseNativePathActions(host, platform.desktop);
  };

  const canUseWorkspaceNativePathActions = (): boolean => isConnectedLocalHost();

  const runWorkspaceNativePathAction = async (
    action: "open" | "reveal",
  ): Promise<void> => {
    if (!isConnectedLocalHost()) {
      setShellStatusBanner(t("workspaceHeader.externalTargetsUnavailable"));
      return;
    }
    try {
      const opened = action === "open"
        ? await openWithDefaultApplication(props.workspace.hostId, props.workspace.cwd)
        : await revealWithDefaultFileManager(props.workspace.hostId, props.workspace.cwd);
      if (!opened) setShellStatusBanner(t("workspaceHeader.externalTargetsUnavailable"));
    } catch (error) {
      setShellStatusBanner(`${t("workspaceHeader.externalTargetsUnavailable")} ${String(error)}`);
    }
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

  // Hydrate tabs & real terminal profiles for a workspace when switched into view,
  // avoiding synchronous read-then-write signal cycles inside `effect` (RT-08) and
  // discovering agents non-destructively even when a Terminal tab is open (UI-12).
  const updateAgentMetaFromRecords = (records: ReadonlyArray<Record<string, unknown>>) => {
    if (disposed || records.length === 0) return;
    agentMetaById.update((prev) => {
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
        const merged = {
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
    if (disposed || matching.length === 0) return;
    updateAgentMetaFromRecords(matching);
    const existing = untracked(() => tabsByWorkspace()[key] ?? []);
    const closedIds = new Set(
      untracked(() => (closedTabsByWorkspace()[key] ?? []).map((item) => item.id)),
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
      tabsByWorkspace.update((prev) => ({ ...prev, [key]: next }));
      return;
    }
    const currentActive = untracked(() => activeTabByWorkspace()[key]);
    const nextActive =
      currentActive && next.some((item) => item.id === currentActive)
        ? currentActive
        : additions[0].id;
    batch(() => {
      tabsByWorkspace.update((prev) => ({ ...prev, [key]: next }));
      activeTabByWorkspace.update((prev) => ({ ...prev, [key]: nextActive }));
      syncDockLayout(key, next, nextActive);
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
    if (!trimmedId || !trimmedProvider || disposed) return;
    updateAgentMetaFromRecords([
      {
        id: trimmedId,
        provider: trimmedProvider,
      },
    ]);
    const tid = `agent:${trimmedId}`;
    tabsByWorkspace.update((prev) => {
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
        if (!disposed) loadingAgents.set(true);
      });
    }
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(ws.hostId);
      const apiRef = api;
      const profilesTask = apiRef
        .listTerminalProfiles()
        .then((list) => {
          if (!disposed) terminalProfiles.set(list);
        })
        .catch(() => {
          // Optional profile fetch.
        });
      const agentsTask = apiRef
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
          const matching = filterAgentsForWorkspace(allAgents, ws.workspaceId);
          mergeDiscoveredAgents(key, ws, matching);
        })
        .catch(() => {
          // Offline host or empty agents list.
        });
      const terminalsTask = apiRef
        .listTerminals(null, ws.workspaceId)
        .then((terms) => {
          if (disposed || !Array.isArray(terms)) return;
          const existing = untracked(() => tabsByWorkspace()[key] ?? []);
          const closedItems = untracked(() => closedTabsByWorkspace()[key] ?? []);
          const hadActive = Boolean(untracked(() => activeTabByWorkspace()[key]));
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
            if (alreadyBound || wasClosed) {
              continue;
            }
            openTerminalTab({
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
        if (showSpinner && !disposed) loadingAgents.set(false);
      });
    } catch {
      api?.dispose();
      if (showSpinner) {
        queueMicrotask(() => {
          if (!disposed) loadingAgents.set(false);
        });
      }
    }
  };

  const wsIdentity = computed(() => `${props.workspace.hostId}:${props.workspace.workspaceId}`);

  // Apply explicit initial route target ONLY when workspace identity or launch target changes
  // so background `workspacesMirror()` metadata updates never yank focus back to Tab 1.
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

    // Defer all tab signal mutations out of the reactive effect body (RT-08).
    queueMicrotask(() => {
      if (disposed) return;
      if (explicitAgent) {
        const existing = untracked(() => tabsByWorkspace()[key] ?? []);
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
            tabsByWorkspace.update((prev) => ({ ...prev, [key]: next }));
            activeTabByWorkspace.update((prev) => ({ ...prev, [key]: tabId }));
            syncDockLayout(key, next, tabId);
          } else {
            activeTabByWorkspace.update((prev) => ({ ...prev, [key]: tabId }));
            syncDockLayout(key, existing, tabId);
          }
        });
        selectPanelAcrossCommit(key, tabId, guardSeq);
      } else if (explicitTerminalId) {
        openTerminalTab({ terminalId: explicitTerminalId });
      } else if (explicitKind === "terminal") {
        const existing = untracked(() => tabsByWorkspace()[key] ?? []);
        if (existing.length === 0) {
          openTerminalTab();
        }
      }
    });
  });

  // Hydrate workspace agents & subscribe to live HostRuntime events keyed by stable `wsIdentity`.
  effect(() => {
    const key = wsIdentity();
    const ws = untracked(() => props.workspace);

    queueMicrotask(() => {
      if (disposed) return;
      const shouldFetch = hydratedKey !== key;
      hydratedKey = key;
      if (shouldFetch) {
        const hadTabs = untracked(() => (tabsByWorkspace()[key]?.length ?? 0) > 0);
        syncWorkspaceAgents(key, ws, !hadTabs);
        void refreshHeaderGitStatus(false);
        void draftStore.hydrateFromStorage().then(() => {
          if (disposed || untracked(() => wsIdentity()) !== key) return;
          if (
            props.initialAgentId ||
            props.initialTerminalId ||
            props.initialTabKind === "terminal"
          ) {
            return;
          }
          const existing = untracked(() => tabsByWorkspace()[key] ?? []);
          if (existing.some((item) => item.kind === "agent" || item.kind === "draft")) {
            return;
          }
          const closedIds = new Set(
            untracked(() => (closedTabsByWorkspace()[key] ?? []).map((item) => item.id)),
          );
          const restoredId = findRestorableDraftIdForWorkspace(ws.workspaceId);
          if (!restoredId || closedIds.has(restoredId)) return;
          const hadActive = Boolean(untracked(() => activeTabByWorkspace()[key]));
          const restoredTab: WorkspaceTabItem = {
            id: restoredId,
            kind: "draft",
            title: t("workspaceHeader.newAgentDraftTitle"),
          };
          const next = [...existing, restoredTab];
          const nextActive = hadActive
            ? untracked(() => activeTabByWorkspace()[key]!)
            : restoredId;
          const guardSeq = !hadActive ? armPromotingTabGuard(key, restoredId) : 0;
          batch(() => {
            tabsByWorkspace.update((prev) => ({ ...prev, [key]: next }));
            activeTabByWorkspace.update((prev) => ({ ...prev, [key]: nextActive }));
            syncDockLayout(key, next, nextActive);
          });
          if (!hadActive) {
            selectPanelAcrossCommit(key, restoredId, guardSeq);
          }
          queueMicrotask(() => {
            if (disposed) return;
            const handle = composers().get(`${key}:${restoredId}`);
            void handle?.reloadDraft();
          });
        });
      }
    });

    // Live discovery for externally created agents (e.g. CLI) & reconnect resync (UI-12).
    let stopHostEvents: (() => void) | null = null;
    let effectActive = true;
    void HostRuntime.onEvent((ev) => {
      if (disposed || !effectActive || ev.hostId !== ws.hostId) return;
      if (ev.kind === "connected" || ev.kind === "subscriptionsRestored") {
        syncWorkspaceAgents(key, ws, false);
        void refreshHeaderGitStatus(false);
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
      if (!effectActive || disposed) {
        stop();
      } else {
        stopHostEvents = stop;
      }
    });

    const stopCheckoutChanges = subscribeCheckoutChanges((ev) => {
      if (disposed || !effectActive || suspendingHandlesForArchive()) return;
      if (ev.hostId !== ws.hostId) return;
      const matchesWs = Boolean(ev.workspaceId && ev.workspaceId === ws.workspaceId);
      const matchesCwd = Boolean(
        ev.cwd && ws.cwd && normalizeSurfaceCwd(ev.cwd) === normalizeSurfaceCwd(ws.cwd),
      );
      if (!matchesWs && !matchesCwd) return;
      void refreshHeaderGitStatus(true);
      const cmpKey = getActiveDiffCompareKey(ws.workspaceId);
      const server = resolveServerId();
      const diffOpen =
        untracked(() => activeTab()?.kind === "diff") ||
        untracked(
          () =>
            sidePaneOpenSignal() &&
            sideDockHasActivePanel(sideDockLayoutSignal().center, "changes"),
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
              if (!disposed && effectActive) {
                setGitDiff(server, ws.cwd, snap, cmpKey);
                activeCompareKey.set(cmpKey);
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
    const tab = activeTab();
    const ws = props.workspace;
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
      if (disposed) return;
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
    const ws = props.workspace;
    if (lifecycle() !== "active") return;
    if (!ws.unread && !ws.attentionReason) return;
    queueMicrotask(() => {
      if (!disposed) {
        void clearWorkspaceAttention(ws.hostId, ws.workspaceId).catch(() => {});
      }
    });
  });

  // Live Git diff subscription whenever side-pane Changes OR a main diff tab is visible (SPC-09).
  effect(() => {
    if (suspendingHandlesForArchive()) return;
    const sideLayout = sideDockLayoutSignal();
    const sideVisible = sidePaneOpenSignal() && sideDockHasActivePanel(sideLayout.center, "changes");
    const mainDiffVisible = activeTab()?.kind === "diff";
    if (!sideVisible && !mainDiffVisible) return;
    const hostId = props.workspace.hostId;
    const cwd = props.workspace.cwd;
    const wsId = props.workspace.workspaceId;
    const server = resolveServerId();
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
        if (!active || suspendingHandlesForArchive()) return;
        const cmpKey = getActiveDiffCompareKey(wsId);
        applyDiffStreamEvent(ev);
        setGitDiff(ev.serverId, ev.cwd, ev.snapshot, cmpKey);
        activeCompareKey.set(cmpKey);
        void refreshHeaderGitStatus(false);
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
          activeCompareKey.set(cmpKey);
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
            .catch(() => { })
            .finally(() => apiToClose.dispose());
        } else if (!subscribeInFlight) {
          apiToClose.dispose();
        }
        // When subscribeInFlight is true, `.then`/`.catch` above performs unsubscribe + dispose.
      }
    };
  });

  const renderTabIcon = (tab: WorkspaceTabItem): JSX.Element => {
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
            composerHandle={(handle) => queueMicrotask(() => {
              if (!disposed) composers.update((previous) => new Map(previous).set(`${wsKey()}:${tab.id}`, handle));
            })}
            hideHeader
            diffStats={(() => {
              const snap = getGitDiff(
                resolveServerId(),
                ws.cwd || ".",
                activeCompareKey(),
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
              openPluginPanel(panel, {
                location: panel.locations.includes("explorer")
                  ? "explorer"
                  : panel.locations.includes("side")
                    ? "side"
                    : "workspace",
                rawParams: { agentId },
              })
            }
            onForkAgent={handleForkAgent}
            onArchiveAgent={async () => {
              const ok = await archiveAgentById(tab.agentId);
              if (ok) closeTab(tab.id);
            }}
            onReplaceWithDraft={async (sel) => {
              await archiveAgentById(tab.agentId);
              replaceTabInPlace(tab.id, {
                id: nextDraftTabId(),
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
              openSubagentTab(tab.agentId ?? "", item)
            }
            onOpenParentAgent={(parentId) =>
              pushOrFocusTab({
                id: `agent:${parentId}`,
                kind: "agent",
                title: t("subagents.parent.parentAgent"),
                agentId: parentId,
              })
            }
            onWorkspaceLinkJump={(link) => {
              openEditorTab(link.path, {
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
            composerHandle={(handle) => queueMicrotask(() => {
              if (!disposed) composers.update((previous) => new Map(previous).set(`${wsKey()}:${tab.id}`, handle));
            })}
            onOpenArchivedAgent={openArchivedAgentTab}
            onAgentCreated={(created) => {
              replaceTabInPlace(tab.id, {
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
          currentTabs().find(
            (item): item is Extract<WorkspaceTabItem, { kind: "agent" }> =>
              item.kind === "agent" && item.agentId === parentId,
          ),
        );
        const parentMeta = untracked(() => agentMetaById()[parentId]);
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
              pushOrFocusTab({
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
            initialTerminalId={tab.terminalId}
            initialProfileId={tab.profileId}
            autoCreate={!tab.terminalId}
            reattachExisting={false}
            autoCreateCommand={tab.autoCreateCommand}
            autoCreateArgs={tab.autoCreateArgs ? [...tab.autoCreateArgs] : undefined}
            showToolbar={false}
            onClose={() => closeTab(tab.id, { skipHistory: true })}
            onTerminalAttached={(term) =>
              bindTerminalTabIdentity(tab.id, term.terminalId, term.title)
            }
            onTitleChange={(title) => updateTerminalTabTitle(tab.id, title)}
            onSplitTerminal={(direction) =>
              openTerminalTab(undefined, undefined, direction === "down" ? "bottom" : "right")
            }
            onWorkspaceLinkJump={(link) =>
              openEditorTab(link.path, {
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
            routeKey={wsKey()}
            initialProfileId={tab.profileId ?? "default"}
            initialUrl={tab.browserUrl ?? "about:blank"}
            isRemoteHost={isHostRemote()}
            onOpenNewTab={({ url, profileId }) => openBrowserTab(url, profileId)}
            onAnnotateElement={handleBrowserAnnotateElement}
            onScreenshotCaptured={handleBrowserScreenshotCaptured}
          />
        );
      case "editor":
        if (suspendingHandlesForArchive()) {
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
            serverId={resolveServerId()}
            cwd={ws.cwd}
            workspaceId={ws.workspaceId}
            boundFilePath={tab.filePath ?? undefined}
            hideTabBar={Boolean(tab.filePath)}
            onPromotePreview={() => pinEditorTab(tab.id)}
          />
        );
      case "diff": {
        if (suspendingHandlesForArchive()) {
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
            serverId={resolveServerId()}
            cwd={ws.cwd}
            agentOrDraftId={targetReviewAgentId()}
            draftComposerId={activeDraftTabId()}
            snapshot={
              getGitDiff(resolveServerId(), ws.cwd || ".", compareKey) ??
              getGitDiff(resolveServerId(), ws.cwd || ".", activeCompareKey())
            }
            hideScopeControls
            onRefresh={refreshActiveDiffSnapshot}
            reviewTargets={reviewAgentTargets()}
            onDirectSendReview={handleDirectSendReview}
            onSendToComposer={(handoff) => void handleDiffSendToComposer(handoff)}
            onLoadEntryOnDemand={(entry) => handleLoadDiffEntryOnDemand(entry)}
          />
        );
      }
      case "branches":
        if (suspendingHandlesForArchive()) {
          return (
            <View class="flex-1 items-center justify-center p-4">
              <Spinner size="sm" />
            </View>
          );
        }
        return (
          <BranchSwitcher
            testID={`workspace-branches-pane-${tab.id}`}
            hostId={ws.hostId}
            serverId={resolveServerId()}
            cwd={ws.cwd}
            workspaceId={ws.workspaceId}
            onOpenFile={(relPath) => openEditorTab(relPath, { preview: true })}
          />
        );
      case "forge":
        if (suspendingHandlesForArchive()) {
          return (
            <View class="flex-1 items-center justify-center p-4">
              <Spinner size="sm" />
            </View>
          );
        }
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
  };

  const renderSidePanePanel = (tab: SidePaneTabKind): JSX.Element => {
    const ws = props.workspace;
    if (suspendingHandlesForArchive() && (tab === "files" || tab === "changes" || tab === "terminal")) {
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
          serverId={resolveServerId()}
          cwd={ws.cwd}
          workspaceId={ws.workspaceId}
          hideModeTabs
          onOpenFile={(evt) => openEditorTab(evt.path, { preview: !evt.pinned })}
          onAddToChat={({ path }) => injectPathMentionToComposer(path)}
          onOpenDiff={(evt) => {
            setDiffFocusTarget(ws.workspaceId, {
              path: evt.path,
              section: mapChangeSectionToDiffSection(evt.section),
              nonce: ++nextDiffFocusNonce,
            });
            openUtilityTab("diff", t("shell.dock.diffTab"));
          }}
          onOpenCommitDiff={(evt) => {
            setDiffCompareOverride(ws.workspaceId, {
              mode: "range",
              base: `${evt.sha}^`,
              head: evt.sha,
            });
            openUtilityTab("diff", t("shell.dock.diffTab"));
          }}
        />
      );
    }
    if (tab === "changes") {
      return (
        <ChangesSidePane
          testID="side-pane-changes-panel"
          hostId={ws.hostId}
          serverId={resolveServerId()}
          cwd={ws.cwd}
          workspaceId={ws.workspaceId}
          onOpenFileDiff={(target) => {
            setDiffFocusTarget(ws.workspaceId, {
              path: target.path,
              section: mapChangeSectionToDiffSection(target.section),
              nonce: ++nextDiffFocusNonce,
            });
            openUtilityTab("diff", t("shell.dock.diffTab"));
          }}
          onOpenFullDiff={() => openUtilityTab("diff", t("shell.dock.diffTab"))}
          onOpenBranchManager={() => openUtilityTab("branches", t("shell.dock.branchesTab"))}
          onOpenCommitDiff={(commit) => {
            setDiffCompareOverride(ws.workspaceId, {
              mode: "range",
              base: `${commit.sha}^`,
              head: commit.sha,
            });
            openUtilityTab("diff", t("shell.dock.diffTab"));
          }}
          onRequestResolveConflicts={() => openUtilityTab("branches", t("shell.dock.branchesTab"))}
          onOpenFile={(relPath) => openEditorTab(relPath, { preview: true })}
          onAddToChat={(relPath) => injectPathMentionToComposer(relPath)}
          onGitChanged={() => void refreshHeaderGitStatus(true)}
        />
      );
    }
    if (tab === "branches") {
      return (
        <BranchSwitcher
          hostId={ws.hostId}
          serverId={resolveServerId()}
          cwd={ws.cwd}
          workspaceId={ws.workspaceId}
          managedWorktree={props.workspace.kind === "worktree"}
          onOpenFile={(relPath) => openEditorTab(relPath, { preview: true })}
          onGitChanged={() => void refreshHeaderGitStatus(true)}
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
            openEditorTab(link.path, {
              line: link.line,
              column: link.column,
              preview: true,
            })
          }
        />
      );
    }
    if (tab === "agent") {
      const agentId = targetReviewAgentId();
      return agentId ? (
        <AgentSessionPane
          testID="side-pane-agent-pane"
          hostId={ws.hostId}
          agentId={agentId}
          workspaceId={ws.workspaceId}
          cwd={ws.cwd}
          hideHeader
          onWorkspaceLinkJump={(link) =>
            openEditorTab(link.path, {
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
      const selectedExplorer = selectedExplorerPluginPanelByWorkspace()[wsKey()];
      const activeMainPlugin = currentTabs().find(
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
          {/* Top 36pt Workspace Header (hidden in Focus mode, aligned horizontally with Sidebar top bar) */}
          {() => (!props.focusMode ? (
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

              {(() => {
                const projLabel =
                  props.workspace.displayName &&
                    props.workspace.displayName !== props.workspace.title
                    ? props.workspace.displayName
                    : props.workspace.cwd.split(/[\\/]/).filter(Boolean).pop();
                if (!projLabel) return null;
                return (
                  <Text
                    testID="workspace-header-project-badge"
                    class="shrink-0 truncate text-xs text-muted-foreground"
                  >
                    {projLabel}
                  </Text>
                );
              })()}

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
                  testID="workspace-menu-copy-path"
                  icon="copy"
                  onSelect={() => {
                    void Clipboard.writeText(props.workspace.cwd).catch(() => { });
                    setShellStatusBanner(`Copied path: ${props.workspace.cwd}`);
                  }}
                >
                  {t("workspaceHeader.copyPath")}
                </MenuItem>
                {props.workspace.branch ? (
                  <MenuItem
                    testID="workspace-menu-copy-branch"
                    icon="git-branch"
                    onSelect={() => {
                      if (!props.workspace.branch) return;
                      void Clipboard.writeText(props.workspace.branch).catch(() => { });
                      setShellStatusBanner(`Copied branch: ${props.workspace.branch}`);
                    }}
                  >
                    {t("workspaceHeader.copyBranch")}
                  </MenuItem>
                ) : null}
                <MenuItem
                  testID="workspace-menu-import-session"
                  icon="download"
                  onSelect={() => openImportSessionSheet()}
                >
                  {t("newWorkspace.importSession")}
                </MenuItem>
                <ArchivedAgentsSubmenu
                  hostId={props.workspace.hostId}
                  workspaceId={props.workspace.workspaceId}
                  onSelectAgent={openArchivedAgentTab}
                />
                <MenuSeparator />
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
                {() => {
                  const wsPanels = listPluginPanels("workspace");
                  if (wsPanels.length === 0) return null;
                  return (
                    <>
                      <MenuSeparator />
                      {wsPanels.map((panel) => (
                        <MenuItem
                          testID={`workspace-menu-plugin-panel-${panel.pluginId}-${panel.id}`}
                          icon={panel.icon ?? "blocks"}
                          onSelect={() => openPluginPanel(panel, { location: "workspace" })}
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
                      onSelect={() => { void triggerArchiveWorkspace(props.workspace); }}
                    >
                      {t("shell.sidebar.contextArchive")}
                    </MenuItem>
                  </>
                ) : null}
              </Menu>
            </View>

            {/* Right: Plugin Header Buttons + Workspace Scripts + Open-in-Folder/Editor + Commit + Toggle Side Pane */}
            <View class="shrink-0 flex-row items-center gap-1.5">
              {() => {
                const headerBtns = listPluginWorkspaceHeaderButtons();
                if (headerBtns.length === 0) return null;
                const ctx = {
                  hostId: props.workspace.hostId,
                  workspaceId: props.workspace.workspaceId,
                };
                return (
                  <View
                    testID="workspace-plugin-header-buttons"
                    class="flex-row items-center gap-1"
                  >
                    {headerBtns.map((btn) => {
                      const btnKey = `${btn.pluginId}:${btn.id}`;
                      const isDisabled = Boolean(btn.disabled?.());
                      const testId = `workspace-plugin-header-btn-${btn.pluginId}-${btn.id}`;
                      if (btn.kind === "menu" || (btn.items && btn.items.length > 0)) {
                        return (
                          <Menu
                            testID={`${testId}-menu`}
                            trigger={
                              <View
                                testID={testId}
                                role="button"
                                focusable={!isDisabled}
                                accessibilityLabel={btn.label}
                                accessibilityState={{ disabled: isDisabled }}
                                class={`h-7 flex-row items-center gap-1 rounded-md px-2 ${
                                  isDisabled ? "opacity-50" : "hover:bg-accent/60"
                                }`}
                              >
                                {btn.icon ? (
                                  <Icon name={btn.icon} size="sm" tone="muted-foreground" />
                                ) : null}
                                <Text class="text-xs font-medium text-foreground">
                                  {btn.label}
                                </Text>
                                <Icon name="chevron-down" size="xs" tone="muted-foreground" />
                              </View>
                            }
                          >
                            {(btn.items ?? []).map((entry) => (
                              <MenuItem
                                testID={`${testId}-item-${entry.id}`}
                                icon={entry.icon}
                                disabled={Boolean(isDisabled || entry.disabled)}
                                onSelect={() => {
                                  void Promise.resolve(entry.onSelect(ctx)).catch((err) => {
                                    setShellStatusBanner(
                                      err instanceof Error ? err.message : String(err),
                                    );
                                  });
                                }}
                              >
                                {entry.label}
                              </MenuItem>
                            ))}
                          </Menu>
                        );
                      }

                      if (btn.kind === "popover" && btn.renderPopover) {
                        const isOpen = () => headerPopoverOpenKey() === btnKey;
                        const closePopover = () => {
                          if (headerPopoverOpenKey() === btnKey) {
                            headerPopoverOpenKey.set(null);
                          }
                        };
                        let popoverBody: JSX.Element;
                        try {
                          popoverBody = btn.renderPopover({
                            ...ctx,
                            close: closePopover,
                          });
                        } catch (err) {
                          popoverBody = (
                            <Text class="p-2 text-xs text-destructive">
                              {err instanceof Error ? err.message : String(err)}
                            </Text>
                          );
                        }
                        return (
                          <Popover
                            testID={`${testId}-popover`}
                            open={isOpen()}
                            onOpenChange={({ open }) => {
                              if (isDisabled && open) return;
                              headerPopoverOpenKey.set(open ? btnKey : null);
                            }}
                            placement="bottom"
                            align="end"
                            trigger={
                              <View
                                testID={testId}
                                role="button"
                                focusable={!isDisabled}
                                accessibilityLabel={btn.label}
                                accessibilityState={{ disabled: isDisabled }}
                                class={`h-7 flex-row items-center gap-1 rounded-md px-2 ${
                                  isDisabled ? "opacity-50" : "hover:bg-accent/60"
                                }`}
                              >
                                {btn.icon ? (
                                  <Icon name={btn.icon} size="sm" tone="muted-foreground" />
                                ) : null}
                                <Text class="text-xs font-medium text-foreground">
                                  {btn.label}
                                </Text>
                              </View>
                            }
                          >
                            {popoverBody}
                          </Popover>
                        );
                      }

                      return (
                        <Button
                          testID={testId}
                          variant="ghost"
                          size="sm"
                          disabled={isDisabled}
                          accessibilityLabel={btn.label}
                          onPress={() => {
                            if (!btn.onPress) return;
                            void Promise.resolve(btn.onPress(ctx)).catch((err) => {
                              setShellStatusBanner(
                                err instanceof Error ? err.message : String(err),
                              );
                            });
                          }}
                        >
                          <View class="flex-row items-center gap-1">
                            {btn.icon ? (
                              <Icon name={btn.icon} size="sm" tone="muted-foreground" />
                            ) : null}
                            <Text class="text-xs font-medium text-foreground">{btn.label}</Text>
                          </View>
                        </Button>
                      );
                    })}
                  </View>
                );
              }}
              <WorkspaceScriptsButton
                testID="workspace-scripts-button"
                hostId={props.workspace.hostId}
                workspaceId={props.workspace.workspaceId}
                onOpenPanel={() =>
                  openUtilityTab("scripts", t("scripts.toggleButton"))
                }
                onOpenUrlInBrowserTab={(url) => openBrowserTab(url)}
              />
              <View
                testID="workspace-open-split-group"
                class="h-7 flex-row items-center overflow-hidden rounded-md border border-border bg-surface-1"
              >
                <Button
                  testID="workspace-open-primary-btn"
                  variant="ghost"
                  size="sm"
                  class="h-7 rounded-none px-2 hover:bg-accent/60"
                  accessibilityLabel={t("workspaceHeader.openInEditor")}
                  disabled={!canUseWorkspaceNativePathActions()}
                  onPress={() => void runWorkspaceNativePathAction("open")}
                >
                  <Icon name="folder" size="sm" tone="foreground" />
                </Button>
                <View class="h-4 w-px bg-border" />
                <Menu
                  testID="workspace-open-editor-btn"
                  trigger={
                    <View
                      accessibilityLabel="Choose open target"
                      class="h-7 w-6 items-center justify-center hover:bg-accent/60"
                    >
                      <Icon name="chevron-down" size="sm" tone="muted-foreground" />
                    </View>
                  }
                >
                  <MenuItem
                    disabled={!canUseWorkspaceNativePathActions()}
                    onSelect={() => void runWorkspaceNativePathAction("open")}
                  >
                    {t("workspaceHeader.openInDefaultApp")}
                  </MenuItem>
                  <MenuItem
                    disabled={!canUseWorkspaceNativePathActions()}
                    onSelect={() => void runWorkspaceNativePathAction("reveal")}
                  >
                    {t("workspaceHeader.showInFileManager")}
                  </MenuItem>
                  <MenuSeparator />
                  <MenuItem onSelect={() => openWorkspaceSidePaneTab("files")}>
                    {t("explorer.title")}
                  </MenuItem>
                  <MenuItem onSelect={() => openEditorTab(null)}>
                    {t("shell.workspaceView.openEditor")}
                  </MenuItem>
                  <MenuItem onSelect={() => openTerminalTab()}>
                    {t("terminal.openTab")}
                  </MenuItem>
                </Menu>
              </View>

              <View
                testID="workspace-git-commit-split-group"
                class="flex-row items-center"
              >
                <GitActionsSplitButton
                  testID="workspace-header-git-actions"
                  actions={headerGitActions()}
                  pendingActionId={pendingGitActionId()}
                  baseRef={gitStatus().defaultBranch}
                  onError={(err) => setShellStatusBanner(String(err))}
                />
              </View>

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
          ) : null)}

          {/* Main Workspace DockArea (split, reorder, zoom, keep-alive, drag-out pop-out — SPC-04) */}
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
                  openTerminal: () => openTerminalTab(),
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
                    const selected = tabs[relative ? (current + index + tabs.length) % tabs.length : index];
                    if (selected) {
                      setTabsForCurrent(tabs, selected.id);
                      dockRef?.selectPanel(selected.id);
                    }
                  },
                  activeComposer: () => composers().get(`${wsKey()}:${activeTabId()}`),
                  tabCount: () => currentTabs().length,
                  hasClosedTab: () => Boolean(closedTabsByWorkspace()[wsKey()]?.length),
                });
              }}
              onLayoutChange={({ layout }) => {
                    const key = wsKey();
                    const tabs = untracked(() => tabsByWorkspace()[key] ?? []);
                    const nextLayout = applyWorkspaceDockLayoutEvent(
                      promotingTabGuard,
                      key,
                      tabs,
                      layout,
                    );
                    dockLayoutByWorkspace.update((prev) => ({
                      ...prev,
                      [key]: nextLayout,
                    }));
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
                      activeTabByWorkspace.update((prev) => ({
                        ...prev,
                        [key]: panel,
                      }));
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
                      screenPoint
                        ? { origin: screenPoint }
                        : { defaultPosition: "center" },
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
                    const tabCount = () => currentTabs().length;
                    const canRename = tab.kind === "agent" || tab.kind === "terminal";
                    let lastFileTabPressAt = 0;
                    return (
                      <ContextMenu
                        testID={`workspace-tab-context-menu-${tab.id}`}
                        trigger={
                          <View
                            testID={`workspace-tab-${tab.id}`}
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
                                  activeTabByWorkspace.update((prev) => ({
                                    ...prev,
                                    [key]: tab.id,
                                  }));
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
                            class={`h-7 min-w-14 shrink flex-row items-center gap-1 rounded-md px-2 ${
                              tabCount() >= 5 ? "max-w-[136px]" : "max-w-40"
                            } ${
                              active
                                ? "bg-surface-2 text-foreground"
                                : "bg-transparent text-muted-foreground hover:bg-surface-hover"
                            }`}
                          >
                            <View class="min-w-0 flex-1 flex-row items-center gap-1.5">
                              {() => renderTabIcon(liveTab())}
                              <Text
                                class={`min-w-0 flex-1 truncate text-xs ${
                                  (() => {
                                    const cur = liveTab();
                                    return cur.kind === "editor" && cur.pinned === false
                                      ? "italic "
                                      : "";
                                  })()
                                }${
                                  active
                                    ? "font-medium text-foreground"
                                    : "text-muted-foreground"
                                }`}
                              >
                                {() => liveTab().title}
                              </Text>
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
                          shortcut={shortcutLabelFor(COMMAND_IDS.dockSplitSide, "mod+\\")}
                          onSelect={() => splitActiveTabSide()}
                        >
                          {t("workspace.tabs.actions.splitRight")}
                        </MenuItem>
                        <MenuItem
                          testID="workspace-tab-more-split-down"
                          icon="rows-2"
                          shortcut={shortcutLabelFor(COMMAND_IDS.dockToggleBottom)}
                          onSelect={() => openTerminalTab(undefined, undefined, "bottom")}
                        >
                          {t("workspace.tabs.actions.splitDown")}
                        </MenuItem>
                        <MenuItem
                          icon="maximize"
                          onSelect={() => dockRef?.toggleZoom()}
                        >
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
                          onAddToChat={({ path }) => injectPathMentionToComposer(path)}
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
                    const tab = untracked(() =>
                      currentTabs().find((item) => item.id === id),
                    );
                    if (!tab) return <View />;
                    return renderMainTabBody(tab);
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

      {/* Collapsible Resizable Right Side Pane (`08-side-pane.png`) */}
      <ResizablePanel
        testID="workspace-side-pane"
        size={sidePaneSizeSignal()}
        minSize={260}
        maxSize={640}
        fixed
        visible={sidePaneOpenSignal() && !props.focusMode}
        onResize={({ size }) => sidePaneSizeSignal.set(size)}
        class="min-h-0 bg-background"
      >
        <View testID="side-pane-header-bar" class="min-h-0 flex-1">
          <DockArea
            ref={(r) => {
              localSideDockRef = r;
              activeSideDockRef = r;
            }}
            testID="workspace-side-pane-dock"
            class="min-h-0 flex-1 bg-background"
            tabBarClass="min-h-9 flex-row items-center gap-0.5 border-b border-border bg-surface-0 px-1.5"
            tabClass="flex-row items-center rounded-md border border-transparent p-0 focus-visible:ring-2 focus-visible:ring-ring"
            layout={sideDockLayoutSignal()}
            panels={SIDE_PANE_TAB_IDS.map((id) => ({
              id,
              closable: false,
              zoomable: true,
            }))}
            renderPanel={({ id }) => renderSidePanePanel(id as SidePaneTabKind)}
            renderTab={({ panel, active }) => {
              return (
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
              );
            }}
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
                  <MenuItem
                    icon="file-diff"
                    onSelect={() => openWorkspaceSidePaneTab("changes")}
                  >
                    {sidePaneTabLabel("changes")}
                  </MenuItem>
                  <MenuItem
                    icon="terminal"
                    shortcut={formatShortcutLabel("mod+j")}
                    onSelect={() => openTerminalTab()}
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
            onOpenTerminal={(opts) => openTerminalTab(opts)}
            onOpenDiff={() => openUtilityTab("diff", t("shell.dock.diffTab"))}
            onOpenBrowser={() => openBrowserTab()}
            onReopenClosedTab={() => reopenClosedTab()}
            onOpenArchivedAgent={openArchivedAgentTab}
            onEditProfiles={() =>
              navigate({ kind: "settings", section: "terminals" })
            }
          />
        </>
      ) : null
    }
    </View>
  );
}

function DraftAgentPane(props: {
  workspace: DirectoryWorkspaceView;
  draftId: string;
  initialProvider?: string;
  initialModel?: string;
  initialThinking?: string;
  composerHandle?: (handle: RichComposerHandle) => void;
  onOpenArchivedAgent?: (agent: ArchivedAgentSummary) => void;
  onAgentCreated: (created: {
    agentId: string;
    title: string;
    providerId: string;
    modelId?: string;
    thinkingId?: string;
  }) => void;
  testID?: string;
}): JSX.Element {
  const initialHost = HostRuntime.listHosts().find((h) => h.hostId === props.workspace.hostId);
  const connected = signal(initialHost?.state === "connected");
  const apiReady = signal(false);
  let activeApi: HostApi | null = null;
  let disposed = false;

  effect(() => {
    const hostId = props.workspace.hostId;
    let stopEvents: (() => void) | null = null;
    disposed = false;

    try {
      activeApi = HostRuntime.getApi(hostId);
    } catch {
      activeApi = null;
    }
    const readyNow = activeApi !== null;
    queueMicrotask(() => {
      if (!disposed) {
        apiReady.set(readyNow);
      }
    });

    void HostRuntime.onEvent((evt) => {
      if (evt.hostId !== hostId || disposed) return;
      if (evt.kind === "connected" || evt.kind === "subscriptionsRestored") {
        connected.set(true);
      } else if (evt.kind === "disconnected") {
        connected.set(false);
      }
    }).then((stop) => {
      if (disposed) stop();
      else stopEvents = stop;
    });

    cleanup(() => {
      disposed = true;
      stopEvents?.();
      activeApi?.dispose();
      activeApi = null;
    });
  });

  const handleFirstSend = async (
    text: string,
    clientMessageId: string,
    attachments: Array<Record<string, unknown>>,
    selectedOpts: DraftOptionSelection,
  ): Promise<unknown> => {
    if (!activeApi) {
      throw new Error(t("composer.disconnected"));
    }
    let provider = selectedOpts.provider || props.initialProvider || "pi";
    let model = selectedOpts.model ?? props.initialModel;
    let thinking = selectedOpts.thinking ?? props.initialThinking;

    if (!selectedOpts.model) {
      try {
        const snapRaw = await activeApi.getProvidersSnapshot(props.workspace.cwd ?? null, null, null);
        const cats = parseProviderSnapshots(snapRaw);
        const targetCat =
          cats.find((c) => c.provider === provider && c.available) ??
          cats.find((c) => c.provider === "pi" && c.available) ??
          cats.find((c) => c.provider !== "mock" && c.available) ??
          cats.find((c) => c.available);
        if (targetCat) {
          provider = targetCat.provider;
          const models = resolveAvailableModels(cats, provider);
          const chosen = models.find((m) => m.isDefault) ?? models[0];
          model = model ?? chosen?.id;
          thinking = thinking ?? chosen?.defaultThinkingOptionId ?? undefined;
        }
      } catch {
        // Fallback to provider defaults.
      }
    }

    const title = props.workspace.title ?? props.workspace.displayName;
    const resp = (await activeApi.createAgent({
      provider,
      model,
      modelId: model,
      mode: selectedOpts.mode,
      modeId: selectedOpts.mode,
      thinking,
      thinkingOptionId: thinking,
      options: selectedOpts.options,
      providerOptions: selectedOpts.options,
      cwd: props.workspace.cwd,
      workspaceId: props.workspace.workspaceId,
      title,
    })) as { payload?: { agent?: { id?: string; title?: string; provider?: string } } };

    const agentId = resp?.payload?.agent?.id;
    if (!agentId) {
      throw new Error("Failed to create agent session");
    }

    const sendResp = await activeApi.sendPrompt(agentId, {
      text,
      clientMessageId,
      attachments,
    });

    props.onAgentCreated({
      agentId,
      title: resp?.payload?.agent?.title ?? title,
      providerId: resp?.payload?.agent?.provider ?? provider,
      modelId: model ?? undefined,
      thinkingId: thinking ?? undefined,
    });
    return sendResp;
  };

  return (
    <View testID={props.testID ?? "workspace-draft-pane"} class="min-h-0 flex-1 bg-background">
      <View class="flex-1 items-center justify-center gap-3 px-6">
        <Text class="text-sm font-medium text-foreground">
          {props.workspace.title ?? props.workspace.displayName}
        </Text>
        <Text class="text-xs text-muted-foreground">
          {props.workspace.cwd}
        </Text>
        <Button
          testID="draft-agent-import-session-btn"
          variant="outline"
          size="sm"
          class="rounded-full border-border-accent bg-surface-1 px-3.5"
          onPress={() => openImportSessionSheet()}
        >
          <View class="flex-row items-center gap-1.5">
            <Icon name="download" size="sm" tone="muted-foreground" />
            <Text class="text-xs font-medium text-foreground">
              {t("newWorkspace.importSession")}
            </Text>
          </View>
        </Button>
        {props.onOpenArchivedAgent ? (
          <ArchivedAgentsLauncherList
            hostId={props.workspace.hostId}
            workspaceId={props.workspace.workspaceId}
            onSelectAgent={props.onOpenArchivedAgent}
          />
        ) : null}
      </View>

      <RichComposer
        hostId={props.workspace.hostId}
        workspaceId={props.workspace.workspaceId}
        draftId={props.draftId}
        cwd={props.workspace.cwd}
        getApi={() => activeApi}
        apiReady={apiReady()}
        connected={connected()}
        isRunning={false}
        initialProvider={props.initialProvider}
        initialModel={props.initialModel}
        initialThinking={props.initialThinking}
        paseoCompact
        onSend={handleFirstSend}
        composerHandle={props.composerHandle}
      />
    </View>
  );
}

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

function WorkspaceWorkflowsHost(props: {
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

export function resolvePluginPanelTitle(pluginId: string, subId: string): string {
  const found = findPluginPanel(pluginId, subId);
  if (found && typeof found.title === "string") return found.title;
  return subId || pluginId;
}

function WorkspaceNewTabMenu(props: {
  pos: { left: number; top: number };
  archivedPage: boolean;
  onArchivedPageChange: (next: boolean) => void;
  menuRef: (el: ViewRef | null) => void;
  onDismiss: (restoreFocus?: boolean) => void;
  hostId: string;
  workspaceId: string;
  hasClosedTab: boolean;
  profiles: readonly TerminalProfileDto[];
  onNewAgent: (provider?: string) => void;
  onOpenTerminal: (opts?: {
    profileId?: string;
    title?: string;
    autoCreateCommand?: string;
  }) => void;
  onOpenDiff: () => void;
  onOpenBrowser: () => void;
  onReopenClosedTab: () => void;
  onOpenArchivedAgent: (agent: ArchivedAgentSummary) => void;
  onEditProfiles: () => void;
}): JSX.Element {
  const choose = (action: () => void) => {
    props.onDismiss(false);
    action();
  };

  const renderRow = (opts: {
    testID?: string;
    icon?: Parameters<typeof Icon>[0]["name"];
    provider?: string;
    label: string;
    shortcut?: string;
    trailingChevron?: boolean;
    disabled?: boolean;
    onPress: () => void;
  }) => (
    <Button
      testID={opts.testID}
      variant="ghost"
      size="sm"
      disabled={opts.disabled}
      onPress={opts.onPress}
      class="h-7 w-full justify-between rounded-(--radius) px-2.5 hover:bg-accent hover:text-accent-foreground focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-50"
    >
      <View class="min-w-0 flex-1 flex-row items-center justify-between gap-3">
        <View class="min-w-0 flex-1 flex-row items-center gap-2">
          {opts.provider ? (
            <ProviderIcon provider={opts.provider} size="sm" />
          ) : opts.icon ? (
            <Icon name={opts.icon} size="sm" tone="muted-foreground" />
          ) : null}
          <Text class="min-w-0 flex-1 truncate text-sm text-popover-foreground">
            {opts.label}
          </Text>
        </View>
        {opts.trailingChevron ? (
          <Icon name="chevron-right" size="sm" tone="muted-foreground" />
        ) : opts.shortcut ? (
          <Text class="shrink-0 text-xs text-muted-foreground tabular-nums">
            {opts.shortcut}
          </Text>
        ) : null}
      </View>
    </Button>
  );

  return (
    <View
      testID="workspace-new-tab-menu-content"
      ref={props.menuRef}
      focusable
      class="absolute z-50 min-w-52 gap-0.5 rounded-(--radius) border border-border-accent bg-surface-1 p-1 text-popover-foreground shadow-md"
      style={{ left: props.pos.left, top: props.pos.top }}
      onKeyDown={(e) => {
        if (e.key === "Escape") {
          props.onDismiss(true);
        }
      }}
    >
      {() => {
        if (props.archivedPage) {
          const list = archivedAgentsForWorkspace(props.hostId, props.workspaceId).slice(
            0,
            ARCHIVED_AGENTS_PREVIEW_LIMIT,
          );
          return (
            <>
              {renderRow({
                testID: "workspace-new-tab-archived-back",
                icon: "chevron-left",
                label: t("common.back"),
                onPress: () => props.onArchivedPageChange(false),
              })}
              <View class="my-1 h-px bg-border" />
              {list.length === 0 ? (
                <Text
                  testID="archived-agents-menu-empty"
                  class="px-2.5 py-1.5 text-sm text-muted-foreground"
                >
                  {t("archivedAgents.empty")}
                </Text>
              ) : (
                <>
                  {list.map((agent) => (
                    <Button
                      testID={`archived-agents-menu-agent-${agent.id}`}
                      variant="ghost"
                      size="sm"
                      onPress={() => choose(() => props.onOpenArchivedAgent(agent))}
                      class="h-7 w-full justify-between rounded-(--radius) px-2.5 hover:bg-accent hover:text-accent-foreground"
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
                    </Button>
                  ))}
                  <View class="my-1 h-px bg-border" />
                  {renderRow({
                    testID: "archived-agents-menu-show-all",
                    label: t("archivedAgents.showAll"),
                    onPress: () => choose(() => showAllArchivedAgents()),
                  })}
                </>
              )}
            </>
          );
        }

        const profs = props.profiles;
        return (
          <>
            {renderRow({
              testID: "workspace-new-tab-menu-agent",
              icon: "square-pen",
              label: t("workspaceHeader.tabAgent"),
              shortcut: shortcutLabelFor(COMMAND_IDS.agentNewTab, "mod+shift+a"),
              onPress: () => choose(() => props.onNewAgent()),
            })}
            {renderRow({
              testID: "workspace-new-tab-menu-terminal",
              icon: "terminal",
              label: t("workspaceHeader.tabTerminal"),
              shortcut: shortcutLabelFor(
                COMMAND_IDS.terminalNewTab,
                platform.os === "macos" ? "ctrl+shift+`" : "mod+j",
              ),
              onPress: () => choose(() => props.onOpenTerminal()),
            })}
            {renderRow({
              testID: "workspace-new-tab-menu-diff",
              icon: "file-diff",
              label: t("shell.dock.diffTab"),
              shortcut: shortcutLabelFor(COMMAND_IDS.diffNewTab, "mod+shift+g"),
              onPress: () => choose(() => props.onOpenDiff()),
            })}
            {renderRow({
              testID: "workspace-new-tab-menu-browser",
              icon: "globe",
              label: t("workspaceHeader.tabBrowser"),
              shortcut: shortcutLabelFor(COMMAND_IDS.browserNewTab, "mod+shift+b"),
              onPress: () => choose(() => props.onOpenBrowser()),
            })}
            <View class="my-1 h-px bg-border" />
            {renderRow({
              testID: "workspace-new-tab-menu-reopen-closed",
              icon: "rotate-ccw",
              label: t("workspaceHeader.reopenClosedTab"),
              disabled: !props.hasClosedTab,
              onPress: () => choose(() => props.onReopenClosedTab()),
            })}
            {renderRow({
              testID: "workspace-header-archived-agents",
              icon: "archive-restore",
              label: t("archivedAgents.title"),
              trailingChevron: true,
              onPress: () => props.onArchivedPageChange(true),
            })}
            {profs.length > 0 ? (
              <>
                <View class="my-1 h-px bg-border" />
                {profs.map((prof) =>
                  renderRow({
                    testID: `workspace-new-tab-menu-profile-${prof.id}`,
                    icon: "terminal",
                    label: prof.label,
                    onPress: () =>
                      choose(() =>
                        props.onOpenTerminal({
                          profileId: prof.id,
                          title: prof.label,
                        }),
                      ),
                  }),
                )}
              </>
            ) : null}
            <View class="my-1 h-px bg-border" />
            {renderRow({
              provider: "claude",
              label: "Claude Code",
              onPress: () =>
                choose(() =>
                  props.onOpenTerminal({
                    title: "Claude Code",
                    autoCreateCommand: "claude",
                  }),
                ),
            })}
            {renderRow({
              provider: "codex",
              label: "Codex",
              onPress: () =>
                choose(() =>
                  props.onOpenTerminal({
                    title: "Codex",
                    autoCreateCommand: "codex",
                  }),
                ),
            })}
            {renderRow({
              provider: "opencode",
              label: "OpenCode",
              onPress: () =>
                choose(() =>
                  props.onOpenTerminal({
                    title: "OpenCode",
                    autoCreateCommand: "opencode",
                  }),
                ),
            })}
            {renderRow({
              provider: "pi",
              label: "Pi",
              onPress: () => choose(() => props.onNewAgent("pi")),
            })}
            <View class="my-1 h-px bg-border" />
            {renderRow({
              testID: "workspace-new-tab-menu-edit-profiles",
              icon: "pencil",
              label: t("workspaceHeader.editProfiles"),
              onPress: () => choose(() => props.onEditProfiles()),
            })}
          </>
        );
      }}
    </View>
  );
}

/**
 * Single-owner store for workspace **Tab** state, pure `DockArea` layout tree
 * algorithms, tab close/reopen history stack, right-hand side-dock layout state,
 * and the `WorkspaceShortcutActions` interface. Extracted from `WorkspaceScreen.tsx`
 * to eliminate the `AppShell -> shell_shortcuts -> WorkspaceScreen -> AppShell`
 * production import cycle.
 *
 * NOTE: Editor file sub-tabs (`openTabsByWs`) remain distinct and live in
 * `src/store/editor_buffers_store.ts`.
 */
import { batch, platform, signal } from "nsh";
import { t } from "nsh/i18n";
import { draftStore } from "../composer/draft_store";
import type { DockAreaLayout, DockAreaRef, IconName } from "../ui";

/** Structured OSC 7501 **Program status** blocked reason kind. */
export type TerminalBlockedKind = "permission" | "question" | "auth";

/** Compact aggregated OSC 7501 **Program status** summary for terminal tabs and toolbars. */
export interface TerminalProgramStatusSummary {
  readonly activityState?: string;
  readonly requiresAttention?: boolean;
  readonly attentionReason?: string | null;
  readonly programApp?: string | null;
  readonly blockedKind?: TerminalBlockedKind | null;
  readonly progress?: number | null;
  readonly statusMessage?: string | null;
  readonly statusTitle?: string | null;
}

/**
 * Returns `true` when `rawUrl`'s authority hostname is NOT strictly a loopback address
 * (`localhost`, `127.0.0.1`, `::1`, or `[::1]`).
 * Rejects substring spoofs such as `https://evil-localhost.example` or `https://127.0.0.1.nip.io`.
 */
export function isRemoteHostUrl(rawUrl: string): boolean {
  const trimmed = rawUrl.trim();
  if (!trimmed) return true;
  const afterScheme = trimmed.replace(/^[a-zA-Z][a-zA-Z0-9+.-]*:\/\//, "");
  const authority = afterScheme.split(/[/?#]/, 1)[0] ?? "";
  const atIdx = authority.lastIndexOf("@");
  const hostPort = atIdx >= 0 ? authority.slice(atIdx + 1) : authority;
  let host = hostPort;
  if (hostPort.startsWith("[")) {
    const closeIdx = hostPort.indexOf("]");
    host = closeIdx >= 0 ? hostPort.slice(0, closeIdx + 1) : hostPort;
  } else {
    const colonIdx = hostPort.lastIndexOf(":");
    if (colonIdx >= 0 && hostPort.indexOf(":") === colonIdx) {
      host = hostPort.slice(0, colonIdx);
    }
  }
  const normalized = host.toLowerCase();
  return (
    normalized !== "localhost" &&
    normalized !== "127.0.0.1" &&
    normalized !== "::1" &&
    normalized !== "[::1]"
  );
}

/** Structural model-choice entry exposed by the active composer to shell commands. */
export interface WorkspaceComposerModelChoice {
  readonly id: string;
  readonly label: string;
  readonly provider: string;
  readonly selected: boolean;
  select(): void;
}

/** Structural subset of composer methods consumed by shell shortcuts and commands. */
export interface WorkspaceComposerShortcutHandle {
  modelChoices(): readonly WorkspaceComposerModelChoice[];
  cycleOption(kind: "mode" | "thinking"): void;
  openVoice(): void;
  canDictate(): boolean;
  toggleDictation(): void;
  openModelPicker(): boolean;
  focus(): void;
}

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
      readonly cwd?: string;
      readonly programStatus?: TerminalProgramStatusSummary | null;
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

export type DockNode = NonNullable<DockAreaLayout["center"]>;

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
 * Strictly filters daemon agents belonging to `workspaceId`.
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
 * Maps a workspace `DiffCompareOverride` to the daemon `diffSubscribe` input.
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

export type SidePaneTabKind =
  | "files"
  | "changes"
  | "branches"
  | "forge"
  | "scripts"
  | "workflows"
  | "terminal"
  | "agent"
  | "plugin";

export const SIDE_PANE_TAB_IDS: readonly SidePaneTabKind[] = [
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

export function sidePaneTabLabel(tab: SidePaneTabKind): string {
  switch (tab) {
    case "files":
      return t("workspaceHeader.sideFiles");
    case "changes":
      return t("workspaceHeader.sideChanges");
    case "branches":
      return t("shell.workspaceView.openBranches");
    case "forge":
      return t("shell.workspaceView.openForge");
    case "scripts":
      return t("scripts.toggleButton");
    case "workflows":
      return t("workflows.panel.openPanel");
    case "terminal":
      return t("workspaceHeader.tabTerminal");
    case "agent":
      return t("workspaceHeader.tabAgent");
    case "plugin":
      return t("workspaceHeader.sidePlugin");
  }
}

export function sidePaneTabIcon(tab: SidePaneTabKind): IconName {
  switch (tab) {
    case "files":
      return "files";
    case "changes":
      return "file-diff";
    case "branches":
      return "git-branch";
    case "forge":
      return "git-pull-request";
    case "scripts":
      return "flask-conical";
    case "workflows":
      return "activity";
    case "terminal":
      return "terminal";
    case "agent":
      return "bot";
    case "plugin":
      return "blocks";
  }
}

export interface WorkspaceTabHistory {
  tabs: WorkspaceTabItem[];
  closed: WorkspaceTabItem[];
  activeId: string;
}

export function findRestorableDraftIdForWorkspace(workspaceId: string): string | null {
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
  activeComposer(): WorkspaceComposerShortcutHandle | undefined;
  tabCount(): number;
  hasClosedTab(): boolean;
}

// ── Private per-workspace tab, dock layout, & side-pane signals ──────────────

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

const tabsByWorkspace = signal<Record<string, WorkspaceTabItem[]>>({});
const activeTabByWorkspace = signal<Record<string, string>>({});
const closedTabsByWorkspace = signal<Record<string, WorkspaceTabItem[]>>({});
const dockLayoutByWorkspace = signal<Record<string, DockAreaLayout>>({});
const sidePaneOpenSignal = signal(false);
const sidePaneSizeSignal = signal(360);
const sidePaneTabSignal = signal<SidePaneTabKind>("changes");
const sideDockLayoutSignal = signal<DockAreaLayout>(DEFAULT_SIDE_DOCK_LAYOUT);
const sideDockLayoutByWorkspace = signal<Record<string, DockAreaLayout>>({});
const sidePaneTabByWorkspace = signal<Record<string, SidePaneTabKind>>({});
const sidePaneOpenByWorkspace = signal<Record<string, boolean>>({});
const selectedExplorerPluginPanelByWorkspace = signal<
  Record<string, { readonly pluginId: string; readonly panelId: string }>
>({});
let activeSideDockWorkspaceKey: string | null = null;
let activeSideDockRef: DockAreaRef | null = null;

// ── Main Dock Tab accessors & mutators ───────────────────────────────────────

export function getWorkspaceTabItems(key: string): WorkspaceTabItem[] {
  return tabsByWorkspace()[key] ?? [];
}

export function setWorkspaceTabItems(key: string, items: WorkspaceTabItem[]): void {
  tabsByWorkspace.update((prev) => ({ ...prev, [key]: items }));
}

export function updateWorkspaceTabItems(
  updater: (prev: Record<string, WorkspaceTabItem[]>) => Record<string, WorkspaceTabItem[]>,
): void {
  tabsByWorkspace.update(updater);
}

export function getActiveWorkspaceTabId(key: string): string | undefined {
  return activeTabByWorkspace()[key];
}

export function setActiveWorkspaceTabId(key: string, tabId: string): void {
  activeTabByWorkspace.update((prev) => ({ ...prev, [key]: tabId }));
}

export function getClosedWorkspaceTabs(key: string): WorkspaceTabItem[] {
  return closedTabsByWorkspace()[key] ?? [];
}

export function setClosedWorkspaceTabs(key: string, items: WorkspaceTabItem[]): void {
  closedTabsByWorkspace.update((prev) => ({ ...prev, [key]: items }));
}

export function getWorkspaceDockLayout(key: string): DockAreaLayout | undefined {
  return dockLayoutByWorkspace()[key];
}

export function setWorkspaceDockLayout(key: string, layout: DockAreaLayout): void {
  dockLayoutByWorkspace.update((prev) => ({ ...prev, [key]: layout }));
}

export function getSelectedExplorerPluginPanel(
  key: string,
): { readonly pluginId: string; readonly panelId: string } | undefined {
  return selectedExplorerPluginPanelByWorkspace()[key];
}

export function setSelectedExplorerPluginPanel(
  key: string,
  panel: { readonly pluginId: string; readonly panelId: string },
): void {
  selectedExplorerPluginPanelByWorkspace.update((prev) => ({ ...prev, [key]: panel }));
}

// ── Side-dock state & helpers ────────────────────────────────────────────────

export function sidePaneSize(): number {
  return sidePaneSizeSignal();
}

export function setSidePaneSize(size: number): void {
  sidePaneSizeSignal.set(size);
}

export function sideDockLayout(): DockAreaLayout {
  return sideDockLayoutSignal();
}

export function setActiveSideDockRef(ref: DockAreaRef | null): void {
  activeSideDockRef = ref;
}

export function clearActiveSideDockRefIf(ref: DockAreaRef | null): void {
  if (activeSideDockRef === ref) {
    activeSideDockRef = null;
  }
}

export function getActiveSideDockPanel(
  node: DockNode | null | undefined,
): SidePaneTabKind | null {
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

export function setActiveWorkspaceSideDock(key: string): void {
  if (activeSideDockWorkspaceKey === key) return;
  activeSideDockWorkspaceKey = key;
  const layout = sideDockLayoutByWorkspace()[key] ?? DEFAULT_SIDE_DOCK_LAYOUT;
  const tab = sidePaneTabByWorkspace()[key] ?? "changes";
  const open = sidePaneOpenByWorkspace()[key] ?? false;
  sideDockLayoutByWorkspace.update((prev) =>
    prev[key] ? prev : { ...prev, [key]: layout },
  );
  sidePaneTabByWorkspace.update((prev) =>
    prev[key] ? prev : { ...prev, [key]: tab },
  );
  sidePaneOpenByWorkspace.update((prev) =>
    prev[key] === undefined ? { ...prev, [key]: open } : prev,
  );
  sideDockLayoutSignal.set(layout);
  sidePaneTabSignal.set(tab);
  sidePaneOpenSignal.set(open);
}

export function persistSideDockLayout(
  layout: DockAreaLayout,
  workspaceKey = activeSideDockWorkspaceKey,
): void {
  if (!workspaceKey) return;
  sideDockLayoutByWorkspace.update((prev) => ({ ...prev, [workspaceKey]: layout }));
  if (workspaceKey === activeSideDockWorkspaceKey) sideDockLayoutSignal.set(layout);
}

function activateSideDockPanel(node: DockNode, panel: SidePaneTabKind): DockNode {
  if (node.type === "tabs") {
    const activeIndex = node.panels.indexOf(panel);
    return activeIndex >= 0 ? { ...node, activeIndex } : node;
  }
  return {
    ...node,
    children: node.children.map((child) => activateSideDockPanel(child, panel)),
  };
}

function activateSideDockLayout(
  layout: DockAreaLayout,
  panel: SidePaneTabKind,
): DockAreaLayout {
  return layout.center
    ? { ...layout, center: activateSideDockPanel(layout.center, panel) }
    : layout;
}

export function sideDockHasActivePanel(
  node: DockNode | null | undefined,
  panel: SidePaneTabKind,
): boolean {
  if (!node) return false;
  if (node.type === "tabs") return node.panels[node.activeIndex ?? 0] === panel;
  return node.children.some((child) => sideDockHasActivePanel(child, panel));
}

function sideDockContainsPanel(
  node: DockNode | null | undefined,
  panel: SidePaneTabKind,
): boolean {
  if (!node) return false;
  if (node.type === "tabs") return node.panels.includes(panel);
  return node.children.some((child) => sideDockContainsPanel(child, panel));
}

function addSideDockPanelToLayout(
  layout: DockAreaLayout,
  panel: SidePaneTabKind,
): DockAreaLayout {
  const center = layout.center;
  if (!center || sideDockContainsPanel(center, panel)) return layout;

  const target = sidePaneTabSignal();
  let added = false;
  const addToGroup = (node: DockNode, targetOnly: boolean): DockNode => {
    if (node.type === "tabs") {
      if (added || (targetOnly && !node.panels.includes(target))) return node;
      added = true;
      return {
        ...node,
        panels: [...node.panels, panel],
        activeIndex: node.panels.length,
      };
    }
    return {
      ...node,
      children: node.children.map((child) => addToGroup(child, targetOnly)),
    };
  };

  let nextCenter = addToGroup(center, true);
  if (!added) nextCenter = addToGroup(center, false);
  return added ? { ...layout, center: nextCenter } : layout;
}

export function setSidePaneTab(
  tab: SidePaneTabKind,
  workspaceKey = activeSideDockWorkspaceKey,
): void {
  if (!workspaceKey) return;
  sidePaneTabByWorkspace.update((prev) => ({ ...prev, [workspaceKey]: tab }));
  if (workspaceKey === activeSideDockWorkspaceKey) sidePaneTabSignal.set(tab);
}

export function toggleWorkspaceSidePane(): void {
  const open = !sidePaneOpenSignal();
  sidePaneOpenSignal.set(open);
  if (activeSideDockWorkspaceKey) {
    sidePaneOpenByWorkspace.update((prev) => ({
      ...prev,
      [activeSideDockWorkspaceKey as string]: open,
    }));
  }
}

export function setWorkspaceSidePaneOpen(open: boolean): void {
  sidePaneOpenSignal.set(open);
  if (activeSideDockWorkspaceKey) {
    sidePaneOpenByWorkspace.update((prev) => ({
      ...prev,
      [activeSideDockWorkspaceKey as string]: open,
    }));
  }
}

export function openWorkspaceSidePaneTab(tab: SidePaneTabKind): void {
  const nextLayout = activateSideDockLayout(
    addSideDockPanelToLayout(sideDockLayoutSignal(), tab),
    tab,
  );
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

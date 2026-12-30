import { Storage, type Point } from "nsh";
import { signal } from "nsh";
import type { DockAreaLayout, DockNode } from "../ui";

/** Supported display modes for one Host's **Host badge**. */
export type HostBadgeMode = "name" | "icon" | "hidden";

/** Supported Sidebar grouping strategies. */
export type SidebarGroupMode = "project" | "status" | "none";

/** Supported Sidebar sorting strategies. */
export type SidebarSortMode = "manual" | "created" | "lastPrompt" | "status" | "statusChange" | "updatedAt";

/** Source used for workspace row titles. */
export type SidebarTitleSource = "title" | "branch";

/** Metadata rows that can be enabled in workspace rows. */
export type SidebarMetaRowId = "branch" | "project" | "host" | "pullRequest" | "checks" | "services" | "labels" | "plugins";

/** Display preferences persisted for the Sidebar projection. */
export interface SidebarDisplayPreferences {
  readonly metaRows: Record<SidebarMetaRowId, boolean>;
  readonly ciStyle: "iconAndText" | "icon" | "none";
  readonly trailing: "diff" | "timestamp";
  readonly pluginBadges: boolean;
}

/** Sidebar filters persisted independently from the transient search query. */
export interface SidebarFilters {
  readonly hostIds: readonly string[];
  readonly projectIds: readonly string[];
  readonly labels: readonly string[];
  readonly showBackground: boolean;
}

/** Default display preferences matching the compact Paseo workspace row. */
export const DEFAULT_SIDEBAR_DISPLAY_PREFERENCES: SidebarDisplayPreferences = {
  metaRows: { branch: false, project: false, host: true, pullRequest: true, checks: true, services: true, labels: true, plugins: true },
  ciStyle: "iconAndText",
  trailing: "timestamp",
  pluginBadges: true,
};

/** Default persisted Sidebar filters. */
export const DEFAULT_SIDEBAR_FILTERS: SidebarFilters = {
  hostIds: [],
  projectIds: [],
  labels: [],
  showBackground: false,
};

/** Configurable Sidebar header slot IDs. */
export type SidebarHeaderItemId = "search" | "newWorkspace" | "hostFilter" | "sort";

/** Configurable Sidebar footer slot IDs. */
export type SidebarFooterItemId = "usage" | "settings" | "gallery" | "connectionStatus";

export interface SidebarSlotItem<Id extends string = string> {
  readonly id: Id;
  readonly visible: boolean;
}

export interface PersistedShellConfig {
  sidebarOpen: boolean;
  /** Persisted left sidebar width in points, clamped to 200-600. */
  sidebarWidth: number;
  showHostBadges: boolean;
  hostBadgeModes: Record<string, HostBadgeMode>;
  sortMode: SidebarSortMode;
  groupMode?: SidebarGroupMode;
  titleSource?: SidebarTitleSource;
  displayPreferences?: SidebarDisplayPreferences;
  filters?: SidebarFilters;
  manualWorkspaceOrder?: string[];
  headerItems: SidebarSlotItem<SidebarHeaderItemId>[];
  footerItems: SidebarSlotItem<SidebarFooterItemId>[];
  windowBounds?: {
    x: number;
    y: number;
    width: number;
    height: number;
  };
}

export interface WorkspaceSortable {
  workspaceId: string;
  lastUserMessageAt?: string | null;
  updatedAt?: string | null;
}

export interface HostLabelReplica {
  key: string;
  hostId: string;
  name: string;
  color: string;
}

export interface ResolvedWorkspaceLabel {
  key: string;
  hostId: string;
  name: string;
  color: string;
}

export interface PopOutPlacement {
  mode: "screenPoint" | "centeredFallback";
  origin?: Point;
  defaultPosition?: "center";
  offset?: Point;
}

export interface PaneEdgeInsets {
  touchesTop: boolean;
  touchesLeft: boolean;
  touchesRight: boolean;
}

export const SHELL_STORAGE_KEY = "lyrel.shell.config.v1";

export const DEFAULT_HEADER_ITEMS: readonly SidebarSlotItem<SidebarHeaderItemId>[] = [
  { id: "search", visible: true },
  { id: "newWorkspace", visible: true },
  { id: "hostFilter", visible: true },
  { id: "sort", visible: true },
];

export const DEFAULT_FOOTER_ITEMS: readonly SidebarSlotItem<SidebarFooterItemId>[] = [
  { id: "usage", visible: true },
  { id: "settings", visible: true },
  { id: "gallery", visible: true },
  { id: "connectionStatus", visible: true },
];

export function createDefaultDockLayout(): DockAreaLayout {
  return {
    center: {
      type: "split",
      id: 1,
      axis: "horizontal",
      children: [
        {
          type: "tabs",
          id: 2,
          panels: ["overview"],
          activeIndex: 0,
        },
      ],
      sizes: [null],
    },
    left: {
      layout: {
        type: "tabs",
        id: 10,
        panels: ["sidebar"],
        activeIndex: 0,
      },
      size: 272,
      open: true,
      collapsible: true,
    },
    right: {
      layout: {
        type: "tabs",
        id: 20,
        panels: ["inspector"],
        activeIndex: 0,
      },
      size: 280,
      open: false,
      collapsible: true,
    },
    bottom: {
      layout: {
        type: "tabs",
        id: 30,
        panels: ["activity"],
        activeIndex: 0,
      },
      size: 180,
      open: false,
      collapsible: true,
    },
  };
}

/**
 * Pure 3-way **Host badge** gate:
 * `visibleHostCount > 1 && globalShowHost && perHostBadgeMode !== "hidden"`.
 */
export function resolveHostBadgeMode(
  visibleHostCount: number,
  globalShowHost: boolean,
  perHostMode: HostBadgeMode | undefined,
): "name" | "icon" | null {
  if (visibleHostCount <= 1) return null;
  if (!globalShowHost) return null;
  const effective = perHostMode ?? "name";
  if (effective === "hidden") return null;
  return effective;
}

function timestampMs(iso: string | null | undefined): number {
  if (!iso) return 0;
  const parsed = Date.parse(iso);
  return Number.isFinite(parsed) ? parsed : 0;
}

/**
 * Sorts workspaces by the persisted Sidebar strategy with deterministic `workspaceId` tie-breaking.
 */
export function sortWorkspaces<T extends WorkspaceSortable>(
  items: readonly T[],
  mode: SidebarSortMode,
): T[] {
  return [...items].sort((a, b) => {
    const aRecord = a as T & { createdAt?: string | null; status?: string | null; statusChangeAt?: string | null };
    const bRecord = b as T & { createdAt?: string | null; status?: string | null; statusChangeAt?: string | null };
    if (mode === "manual") return a.workspaceId.localeCompare(b.workspaceId);
    const statusRank = (status: string): number => ({ running: 5, waiting: 4, error: 3, pending: 2, done: 1 }[status] ?? 0);
    const aPrimary = mode === "lastPrompt"
      ? timestampMs(a.lastUserMessageAt ?? a.updatedAt)
      : mode === "created"
        ? timestampMs(aRecord.createdAt ?? a.updatedAt)
        : mode === "statusChange"
          ? timestampMs(aRecord.statusChangeAt ?? a.updatedAt)
          : mode === "status"
            ? statusRank(aRecord.status ?? "")
            : timestampMs(a.updatedAt);
    const bPrimary = mode === "lastPrompt"
      ? timestampMs(b.lastUserMessageAt ?? b.updatedAt)
      : mode === "created"
        ? timestampMs(bRecord.createdAt ?? b.updatedAt)
        : mode === "statusChange"
          ? timestampMs(bRecord.statusChangeAt ?? b.updatedAt)
          : mode === "status"
            ? statusRank(bRecord.status ?? "")
            : timestampMs(b.updatedAt);
    if (bPrimary !== aPrimary) return bPrimary - aPrimary;
    const aFallback = timestampMs(a.updatedAt);
    const bFallback = timestampMs(b.updatedAt);
    if (bFallback !== aFallback) return bFallback - aFallback;
    return a.workspaceId.localeCompare(b.workspaceId);
  });
}

/**
 * Resolves workspace labels against independent per-Host label replicas so
 * identical label names on different Hosts preserve their own distinct colors.
 */
export function resolveLabelsForWorkspace(
  hostId: string,
  assignedNames: readonly string[] | null | undefined,
  mergedLabels: readonly HostLabelReplica[],
): ResolvedWorkspaceLabel[] {
  if (!assignedNames || assignedNames.length === 0) return [];
  const hostMap = new Map<string, HostLabelReplica>();
  for (const label of mergedLabels) {
    if (label.hostId === hostId) {
      hostMap.set(label.name.toLowerCase(), label);
    }
  }
  return assignedNames.map((name) => {
    const replica = hostMap.get(name.toLowerCase());
    return {
      key: `${hostId}:${name}`,
      hostId,
      name: replica?.name ?? name,
      color: replica?.color ?? "muted",
    };
  });
}

/** Reorders a slot list by moving `fromId` onto `toId`'s position. */
export function reorderSlots<Id extends string>(
  items: readonly SidebarSlotItem<Id>[],
  fromId: Id,
  toId: Id,
): SidebarSlotItem<Id>[] {
  if (fromId === toId) return [...items];
  const fromIdx = items.findIndex((i) => i.id === fromId);
  const toIdx = items.findIndex((i) => i.id === toId);
  if (fromIdx < 0 || toIdx < 0) return [...items];
  const next = [...items];
  const [moved] = next.splice(fromIdx, 1);
  next.splice(toIdx, 0, moved);
  return next;
}

/** Moves a slot item up (`-1`) or down (`+1`) for accessible keyboard reordering. */
export function shiftSlot<Id extends string>(
  items: readonly SidebarSlotItem<Id>[],
  id: Id,
  delta: -1 | 1,
): SidebarSlotItem<Id>[] {
  const idx = items.findIndex((i) => i.id === id);
  const nextIdx = idx + delta;
  if (idx < 0 || nextIdx < 0 || nextIdx >= items.length) return [...items];
  return reorderSlots(items, id, items[nextIdx].id);
}

/**
 * Computes window placement when popping a DockArea panel out of its window.
 * When `screenPoint` is `null` (Linux), gracefully falls back to centered
 * placement with a stepped offset cascade so popped-out windows remain visible.
 */
export function computePopOutPlacement(
  screenPoint: Point | null,
  fallbackIndex: number,
): PopOutPlacement {
  if (screenPoint !== null) {
    return {
      mode: "screenPoint",
      origin: { x: Math.round(screenPoint.x), y: Math.round(screenPoint.y) },
    };
  }
  const step = ((fallbackIndex % 6) + 1) * 24;
  return {
    mode: "centeredFallback",
    defaultPosition: "center",
    offset: { x: step, y: step },
  };
}

/**
 * Computes which outer window edges a tab group touches inside a `DockAreaLayout`
 * so ONLY edge panes add safe-area / window-control inset avoidance.
 */
export function computePaneEdgeInsets(
  layout: DockAreaLayout,
  targetGroupId: number,
): PaneEdgeInsets {
  const leftDockOpen = Boolean(layout.left?.open);
  const rightDockOpen = Boolean(layout.right?.open);

  function walk(
    node: DockNode,
    edges: PaneEdgeInsets,
  ): PaneEdgeInsets | null {
    if (node.type === "tabs") {
      return node.id === targetGroupId ? edges : null;
    }
    const count = node.children.length;
    for (let i = 0; i < count; i++) {
      const childEdges: PaneEdgeInsets =
        node.axis === "horizontal"
          ? {
              touchesTop: edges.touchesTop,
              touchesLeft: edges.touchesLeft && i === 0,
              touchesRight: edges.touchesRight && i === count - 1,
            }
          : {
              touchesTop: edges.touchesTop && i === 0,
              touchesLeft: edges.touchesLeft,
              touchesRight: edges.touchesRight,
            };
      const found = walk(node.children[i], childEdges);
      if (found) return found;
    }
    return null;
  }

  const centerHit = walk(layout.center, {
    touchesTop: true,
    touchesLeft: !leftDockOpen,
    touchesRight: !rightDockOpen,
  });
  if (centerHit) return centerHit;

  if (layout.left) {
    const leftHit = walk(layout.left.layout, {
      touchesTop: true,
      touchesLeft: true,
      touchesRight: false,
    });
    if (leftHit) return leftHit;
  }

  if (layout.right) {
    const rightHit = walk(layout.right.layout, {
      touchesTop: true,
      touchesLeft: false,
      touchesRight: true,
    });
    if (rightHit) return rightHit;
  }

  return { touchesTop: false, touchesLeft: false, touchesRight: false };
}

// ---------------------------------------------------------------------------
// Private reactive shell state (TSX single write owner)
// ---------------------------------------------------------------------------

const sidebarOpenSignal = signal(true);
const sidebarWidthSignal = signal(320);
const focusModeSignal = signal(false);
const focusModePreviousSidebarOpenSignal = signal<boolean | null>(null);
const sidebarSearchSignal = signal("");
const hostFilterSignal = signal<string | null>(null);
const showHostBadgesSignal = signal(true);
const hostBadgeModesSignal = signal<Record<string, HostBadgeMode>>({});
const sortModeSignal = signal<SidebarSortMode>("lastPrompt");
const groupModeSignal = signal<SidebarGroupMode>("project");
const titleSourceSignal = signal<SidebarTitleSource>("title");
const displayPreferencesSignal = signal<SidebarDisplayPreferences>(DEFAULT_SIDEBAR_DISPLAY_PREFERENCES);
const sidebarFiltersSignal = signal<SidebarFilters>(DEFAULT_SIDEBAR_FILTERS);
const manualWorkspaceOrderSignal = signal<string[]>([]);
const selectedWorkspaceIdsSignal = signal<string[]>([]);
const headerItemsSignal = signal<SidebarSlotItem<SidebarHeaderItemId>[]>([...DEFAULT_HEADER_ITEMS]);
const footerItemsSignal = signal<SidebarSlotItem<SidebarFooterItemId>[]>([...DEFAULT_FOOTER_ITEMS]);
const dockLayoutSignal = signal<DockAreaLayout>(createDefaultDockLayout());
const zoomedPanelSignal = signal<string | null>(null);
const commandCenterOpenSignal = signal(false);
const popOutCounterSignal = signal(0);
const lastPopOutNoticeSignal = signal<string | null>(null);
const windowBoundsSignal = signal<PersistedShellConfig["windowBounds"]>(undefined);
const statusBannerSignal = signal<string | null>(null);

// Per-panel preserved UI counter proving DockArea keep-alive across splits/moves.
const panelCountersSignal = signal<Record<string, number>>({});

// Transient UI notice list for single-shell feedback (deep-link copy, blocked shortcut, etc.).
export function shellStatusBanner(): string | null {
  return statusBannerSignal();
}

export function setShellStatusBanner(message: string | null): void {
  statusBannerSignal.set(message);
}

export function sidebarOpen(): boolean {
  return sidebarOpenSignal();
}

export function sidebarWidth(): number {
  return sidebarWidthSignal();
}

export function setSidebarWidth(width: number): void {
  const next = Math.max(200, Math.min(600, Math.round(width)));
  sidebarWidthSignal.set(next);
  void persistShellConfig();
}

export function focusMode(): boolean {
  return focusModeSignal();
}

export function setFocusMode(enabled: boolean): void {
  if (enabled === focusModeSignal()) return;
  if (enabled) {
    focusModePreviousSidebarOpenSignal.set(sidebarOpenSignal());
    focusModeSignal.set(true);
    return;
  }
  focusModeSignal.set(false);
  const previous = focusModePreviousSidebarOpenSignal();
  if (previous !== null) sidebarOpenSignal.set(previous);
  focusModePreviousSidebarOpenSignal.set(null);
}

export function toggleFocusMode(): void {
  setFocusMode(!focusModeSignal());
}

export function setSidebarOpen(open: boolean): void {
  sidebarOpenSignal.set(open);
  dockLayoutSignal.update((layout) => ({
    ...layout,
    left: layout.left ? { ...layout.left, open } : layout.left,
  }));
  void persistShellConfig();
}

export function toggleSidebar(): void {
  setSidebarOpen(!sidebarOpenSignal());
}

export function sidebarSearch(): string {
  return sidebarSearchSignal();
}

export function setSidebarSearch(query: string): void {
  sidebarSearchSignal.set(query);
}

export function hostFilter(): string | null {
  return hostFilterSignal();
}

export function setHostFilter(hostId: string | null): void {
  hostFilterSignal.set(hostId);
  sidebarFiltersSignal.update((current) => ({ ...current, hostIds: hostId ? [hostId] : [] }));
  void persistShellConfig();
}

export function showHostBadges(): boolean {
  return showHostBadgesSignal();
}

export function setShowHostBadges(show: boolean): void {
  showHostBadgesSignal.set(show);
  void persistShellConfig();
}

export function hostBadgeModes(): Record<string, HostBadgeMode> {
  return hostBadgeModesSignal();
}

export function getHostBadgeMode(hostId: string): HostBadgeMode {
  return hostBadgeModesSignal()[hostId] ?? "name";
}

export function setHostBadgeMode(hostId: string, mode: HostBadgeMode): void {
  hostBadgeModesSignal.update((prev) => ({ ...prev, [hostId]: mode }));
  void persistShellConfig();
}

export function sidebarSortMode(): SidebarSortMode {
  return sortModeSignal();
}

export function setSidebarSortMode(mode: SidebarSortMode): void {
  sortModeSignal.set(mode);
  void persistShellConfig();
}

/** Returns the current Sidebar grouping strategy. */
export function sidebarGroupMode(): SidebarGroupMode { return groupModeSignal(); }

/** Persists the Sidebar grouping strategy. */
export function setSidebarGroupMode(mode: SidebarGroupMode): void {
  groupModeSignal.set(mode);
  void persistShellConfig();
}

/** Returns the current workspace title source. */
export function sidebarTitleSource(): SidebarTitleSource { return titleSourceSignal(); }

/** Persists the workspace title source. */
export function setSidebarTitleSource(source: SidebarTitleSource): void {
  titleSourceSignal.set(source);
  void persistShellConfig();
}

/** Returns Sidebar metadata and trailing display preferences. */
export function sidebarDisplayPreferences(): SidebarDisplayPreferences { return displayPreferencesSignal(); }

/** Updates one Sidebar display preference without mutating callers' objects. */
export function setSidebarDisplayPreferences(patch: Partial<Omit<SidebarDisplayPreferences, "metaRows">> & { metaRows?: Partial<Record<SidebarMetaRowId, boolean>> }): void {
  displayPreferencesSignal.update((current) => ({
    ...current,
    ...patch,
    metaRows: patch.metaRows ? { ...current.metaRows, ...patch.metaRows } : current.metaRows,
  }));
  void persistShellConfig();
}

/** Returns persisted Host, Project, label, and background filters. */
export function sidebarFilters(): SidebarFilters { return sidebarFiltersSignal(); }

/** Updates Sidebar filters while preserving unspecified dimensions. */
export function setSidebarFilters(patch: Partial<SidebarFilters>): void {
  sidebarFiltersSignal.update((current) => ({ ...current, ...patch }));
  void persistShellConfig();
}

/** Returns the explicit manual workspace order. */
export function manualWorkspaceOrder(): string[] { return manualWorkspaceOrderSignal(); }

/** Persists a manual workspace order, retaining only unique IDs. */
export function setManualWorkspaceOrder(ids: readonly string[]): void {
  manualWorkspaceOrderSignal.set([...new Set(ids)]);
  void persistShellConfig();
}

/** Moves one workspace in the manual order and persists the result. */
export function moveWorkspaceManual(workspaceId: string, toIndex: number): void {
  manualWorkspaceOrderSignal.update((current) => {
    const next = [...current];
    const from = next.indexOf(workspaceId);
    if (from >= 0) next.splice(from, 1);
    next.splice(Math.max(0, Math.min(toIndex, next.length)), 0, workspaceId);
    return next;
  });
  void persistShellConfig();
}

/** Returns the IDs selected for Sidebar batch actions. */
export function selectedWorkspaceIds(): string[] { return selectedWorkspaceIdsSignal(); }

/** Adds or removes one workspace from Sidebar batch selection. */
export function toggleWorkspaceSelection(workspaceId: string): void {
  selectedWorkspaceIdsSignal.update((current) => current.includes(workspaceId)
    ? current.filter((id) => id !== workspaceId)
    : [...current, workspaceId]);
}

/** Clears Sidebar batch selection, including Escape cancellation. */
export function clearWorkspaceSelection(): void { selectedWorkspaceIdsSignal.set([]); }

export function sidebarHeaderItems(): SidebarSlotItem<SidebarHeaderItemId>[] {
  return headerItemsSignal();
}

export function moveSidebarHeaderItem(fromId: SidebarHeaderItemId, toId: SidebarHeaderItemId): void {
  headerItemsSignal.update((items) => reorderSlots(items, fromId, toId));
  void persistShellConfig();
}

export function shiftSidebarHeaderItem(id: SidebarHeaderItemId, delta: -1 | 1): void {
  headerItemsSignal.update((items) => shiftSlot(items, id, delta));
  void persistShellConfig();
}

export function setSidebarHeaderItemVisible(id: SidebarHeaderItemId, visible: boolean): void {
  headerItemsSignal.update((items) =>
    items.map((item) => (item.id === id ? { ...item, visible } : item)),
  );
  void persistShellConfig();
}

export function sidebarFooterItems(): SidebarSlotItem<SidebarFooterItemId>[] {
  return footerItemsSignal();
}

export function moveSidebarFooterItem(fromId: SidebarFooterItemId, toId: SidebarFooterItemId): void {
  footerItemsSignal.update((items) => reorderSlots(items, fromId, toId));
  void persistShellConfig();
}

export function shiftSidebarFooterItem(id: SidebarFooterItemId, delta: -1 | 1): void {
  footerItemsSignal.update((items) => shiftSlot(items, id, delta));
  void persistShellConfig();
}

export function setSidebarFooterItemVisible(id: SidebarFooterItemId, visible: boolean): void {
  footerItemsSignal.update((items) =>
    items.map((item) => (item.id === id ? { ...item, visible } : item)),
  );
  void persistShellConfig();
}

export function dockLayout(): DockAreaLayout {
  return dockLayoutSignal();
}

export function setDockLayout(layout: DockAreaLayout): void {
  dockLayoutSignal.set(layout);
  if (layout.left && typeof layout.left.open === "boolean") {
    sidebarOpenSignal.set(layout.left.open);
  }
}

export function zoomedPanel(): string | null {
  return zoomedPanelSignal();
}

export function setZoomedPanel(panelId: string | null): void {
  zoomedPanelSignal.set(panelId);
}

export function commandCenterOpen(): boolean {
  return commandCenterOpenSignal();
}

export function setCommandCenterOpen(open: boolean): void {
  commandCenterOpenSignal.set(open);
}

export function nextPopOutPlacement(screenPoint: Point | null): PopOutPlacement {
  const idx = popOutCounterSignal();
  popOutCounterSignal.set(idx + 1);
  return computePopOutPlacement(screenPoint, idx);
}

export function lastPopOutNotice(): string | null {
  return lastPopOutNoticeSignal();
}

export function setLastPopOutNotice(msg: string | null): void {
  lastPopOutNoticeSignal.set(msg);
}

export function savedWindowBounds(): PersistedShellConfig["windowBounds"] {
  return windowBoundsSignal();
}

export function saveWindowBounds(bounds: {
  x: number;
  y: number;
  width: number;
  height: number;
}): void {
  windowBoundsSignal.set(bounds);
  void persistShellConfig();
}

export function panelCounter(panelId: string): number {
  return panelCountersSignal()[panelId] ?? 0;
}

export function bumpPanelCounter(panelId: string): void {
  panelCountersSignal.update((prev) => ({
    ...prev,
    [panelId]: (prev[panelId] ?? 0) + 1,
  }));
}

export function snapshotShellConfig(): PersistedShellConfig {
  return {
    sidebarOpen: sidebarOpenSignal(),
    sidebarWidth: sidebarWidthSignal(),
    showHostBadges: showHostBadgesSignal(),
    hostBadgeModes: hostBadgeModesSignal(),
    sortMode: sortModeSignal(),
    groupMode: groupModeSignal(),
    titleSource: titleSourceSignal(),
    displayPreferences: displayPreferencesSignal(),
    filters: sidebarFiltersSignal(),
    manualWorkspaceOrder: manualWorkspaceOrderSignal(),
    headerItems: headerItemsSignal(),
    footerItems: footerItemsSignal(),
    windowBounds: windowBoundsSignal(),
  };
}

export async function persistShellConfig(): Promise<void> {
  try {
    await Storage.setItem(SHELL_STORAGE_KEY, JSON.stringify(snapshotShellConfig()));
  } catch {
    // Non-fatal in constrained storage environments.
  }
}

export async function hydrateShellConfig(): Promise<void> {
  try {
    const raw = await Storage.getItem(SHELL_STORAGE_KEY);
    if (!raw) return;
    const parsed = JSON.parse(raw) as Partial<PersistedShellConfig>;
    if (typeof parsed.sidebarOpen === "boolean") {
      const open = parsed.sidebarOpen;
      sidebarOpenSignal.set(open);
      dockLayoutSignal.update((layout) => ({
        ...layout,
        left: layout.left ? { ...layout.left, open } : layout.left,
      }));
    }
    if (typeof parsed.sidebarWidth === "number" && Number.isFinite(parsed.sidebarWidth)) {
      sidebarWidthSignal.set(Math.max(200, Math.min(600, Math.round(parsed.sidebarWidth))));
    }
    if (typeof parsed.showHostBadges === "boolean") showHostBadgesSignal.set(parsed.showHostBadges);
    if (parsed.hostBadgeModes && typeof parsed.hostBadgeModes === "object") {
      hostBadgeModesSignal.set(parsed.hostBadgeModes);
    }
    if (["manual", "created", "lastPrompt", "status", "statusChange", "updatedAt"].includes(parsed.sortMode ?? "")) {
      sortModeSignal.set(parsed.sortMode as SidebarSortMode);
    }
    if (parsed.groupMode === "project" || parsed.groupMode === "status" || parsed.groupMode === "none") groupModeSignal.set(parsed.groupMode);
    if (parsed.titleSource === "title" || parsed.titleSource === "branch") titleSourceSignal.set(parsed.titleSource);
    if (parsed.displayPreferences && typeof parsed.displayPreferences === "object") {
      const prefs = parsed.displayPreferences as Partial<SidebarDisplayPreferences>;
      displayPreferencesSignal.set({
        ...DEFAULT_SIDEBAR_DISPLAY_PREFERENCES,
        ...prefs,
        metaRows: { ...DEFAULT_SIDEBAR_DISPLAY_PREFERENCES.metaRows, ...(prefs.metaRows ?? {}) },
      });
    }
    if (parsed.filters && typeof parsed.filters === "object") {
      const hydratedFilters = { ...DEFAULT_SIDEBAR_FILTERS, ...(parsed.filters as Partial<SidebarFilters>) };
      sidebarFiltersSignal.set(hydratedFilters);
      hostFilterSignal.set(hydratedFilters.hostIds[0] ?? null);
    }
    if (Array.isArray(parsed.manualWorkspaceOrder)) manualWorkspaceOrderSignal.set([...new Set(parsed.manualWorkspaceOrder.filter((id): id is string => typeof id === "string"))]);
    if (Array.isArray(parsed.headerItems) && parsed.headerItems.length > 0) {
      headerItemsSignal.set(parsed.headerItems);
    }
    if (Array.isArray(parsed.footerItems) && parsed.footerItems.length > 0) {
      footerItemsSignal.set(parsed.footerItems);
    }
    if (parsed.windowBounds) {
      windowBoundsSignal.set(parsed.windowBounds);
    }
  } catch {
    // Corrupt persisted config falls back cleanly to defaults.
  }
}

/** Resets shell UI signals back to clean defaults (useful for isolated tests). */
export function resetShellStore(): void {
  sidebarOpenSignal.set(true);
  sidebarWidthSignal.set(320);
  focusModeSignal.set(false);
  focusModePreviousSidebarOpenSignal.set(null);
  sidebarSearchSignal.set("");
  hostFilterSignal.set(null);
  showHostBadgesSignal.set(true);
  hostBadgeModesSignal.set({});
  sortModeSignal.set("lastPrompt");
  groupModeSignal.set("project");
  titleSourceSignal.set("title");
  displayPreferencesSignal.set(DEFAULT_SIDEBAR_DISPLAY_PREFERENCES);
  sidebarFiltersSignal.set(DEFAULT_SIDEBAR_FILTERS);
  manualWorkspaceOrderSignal.set([]);
  selectedWorkspaceIdsSignal.set([]);
  headerItemsSignal.set([...DEFAULT_HEADER_ITEMS]);
  footerItemsSignal.set([...DEFAULT_FOOTER_ITEMS]);
  dockLayoutSignal.set(createDefaultDockLayout());
  zoomedPanelSignal.set(null);
  commandCenterOpenSignal.set(false);
  popOutCounterSignal.set(0);
  lastPopOutNoticeSignal.set(null);
  statusBannerSignal.set(null);
  panelCountersSignal.set({});
}

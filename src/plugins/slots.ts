/**
 * Core plugin UI slot registry designed for extensibility by Ticket 10.
 *
 * Covers:
 * - Screens & Settings screens (extracts URL query `param.*`, static/dynamic titles)
 * - Sidebar slots (custom views, Header items, Footer items, single-slot Workspace row badge)
 *   with **multi-host same-`pluginId` deduplication** (single Sidebar entry)
 * - Workspace / Explorer / File panels (`locations`, `params` validation, `identity` dedup key,
 *   `minWidth`, file extension/name takeover, isolated per-tab persisted `tab.state` / `setState`,
 *   `setModified`, `setTitle`, `revision`)
 * - Shared ref-counted session observer pool for embedded `AgentChat`
 * - Clean `registerDeepSlot` extension seam so Ticket 10 can attach Command Center,
 *   Actions, Slash commands, Composer, Attachment sources, Timeline & Code block renderers
 *   without rewriting this module.
 */
import { signal, Storage, type JSX } from "nsh";
import type { IconName } from "../ui";
import { useLyrel, type LyrelReadOnlySnapshot } from "./frozen_state";
import { translatePlugin, type PluginTranslationParams } from "./i18n";

/** Allowed layout locations for plugin panels. */
export type PluginPanelLocation = "workspace" | "explorer" | "file" | "side";

/** Host option shown in the panel header **Host Switcher**. */
export interface PluginHostOption {
  readonly hostId: string;
  readonly label: string;
  readonly connected: boolean;
}

/** Dynamic or static title resolver. */
export type PluginDynamicTitle<Ctx> = string | ((ctx: Ctx) => string);

/** Context injected when rendering a plugin Screen or Settings screen. */
export interface PluginScreenRenderContext {
  readonly pluginId: string;
  readonly screenId: string;
  readonly hostId: string | null;
  readonly params: Readonly<Record<string, string>>;
  readonly lyrel: () => Readonly<LyrelReadOnlySnapshot>;
  readonly t: (key: string, params?: PluginTranslationParams) => string;
  readonly setTitle: (nextTitle: string) => void;
}

/** Contribution describing a plugin Screen or Settings screen. */
export interface PluginScreenContribution {
  readonly id: string;
  readonly pluginId: string;
  readonly title: PluginDynamicTitle<PluginScreenRenderContext>;
  readonly isSettings?: boolean;
  readonly icon?: IconName;
  readonly render: (ctx: PluginScreenRenderContext) => JSX.Element;
}

/** Contribution describing a Sidebar custom view or Header/Footer item. */
export interface PluginSidebarItemContribution {
  readonly id: string;
  readonly pluginId: string;
  readonly slot: "view" | "header" | "footer";
  readonly title: PluginDynamicTitle<{ hostIds: readonly string[]; t: (k: string, p?: PluginTranslationParams) => string }>;
  readonly icon?: IconName;
  readonly order?: number;
  readonly render: (ctx: {
    pluginId: string;
    hostIds: readonly string[];
    activeHostId: string | null;
    t: (key: string, params?: PluginTranslationParams) => string;
  }) => JSX.Element;
}

/** Active custom Sidebar view selection (`null` means Paseo/Lyrel default workspace list). */
export interface ActivePluginSidebarView {
  readonly pluginId: string;
  readonly viewId: string;
}

/** Contribution describing a per-agent item rendered at the bottom of the chat timeline (before turn status). */
export interface PluginChatFooterItemContribution {
  readonly id: string;
  readonly pluginId: string;
  readonly order?: number;
  readonly render: (ctx: {
    pluginId: string;
    hostId: string | null;
    workspaceId?: string;
    agentId: string;
    lyrel: () => Readonly<LyrelReadOnlySnapshot>;
    t: (key: string, params?: PluginTranslationParams) => string;
  }) => JSX.Element | null;
}

/** Single-slot badge rendered on a Sidebar **Workspace** row. */
export interface PluginWorkspaceRowBadgeContribution {
  readonly id: string;
  readonly pluginId: string;
  readonly order?: number;
  readonly resolve: (ctx: {
    hostId: string;
    workspaceId: string;
    cwd: string;
    labels: readonly string[];
  }) => { label: string; tone?: "default" | "success" | "warning" | "destructive" | "info" | "muted" } | null;
}

/** Result of validating plugin panel params. */
export type PluginParamValidationResult =
  | { readonly ok: true; readonly value: Readonly<Record<string, unknown>> }
  | { readonly ok: false; readonly error: string };

/** Isolated per-tab mutable state handle scoped strictly to `(hostId, pluginId, tabId)`. */
export interface PluginPanelTabHandle<T = Record<string, unknown>> {
  readonly hostId: string;
  readonly pluginId: string;
  readonly tabId: string;
  readonly state: () => Readonly<T>;
  readonly revision: () => number;
  readonly modified: () => boolean;
  readonly title: () => string;
  readonly setState: (next: T | ((prev: Readonly<T>) => T)) => void;
  readonly setModified: (modified: boolean) => void;
  readonly setTitle: (nextTitle: string) => void;
}

/** Context injected when rendering a plugin Workspace / Explorer / File panel. */
export interface PluginPanelRenderContext {
  readonly pluginId: string;
  readonly panelId: string;
  readonly hostId: string;
  readonly tab: PluginPanelTabHandle;
  readonly params: Readonly<Record<string, unknown>>;
  readonly filePath: string | null;
  readonly lyrel: () => Readonly<LyrelReadOnlySnapshot>;
  readonly t: (key: string, params?: PluginTranslationParams) => string;
}

/** Contribution describing a Workspace / Explorer / File plugin panel. */
export interface PluginPanelContribution {
  readonly id: string;
  readonly pluginId: string;
  readonly title: PluginDynamicTitle<{ hostId: string; params: Readonly<Record<string, unknown>>; t: (k: string, p?: PluginTranslationParams) => string }>;
  readonly locations: readonly PluginPanelLocation[];
  readonly icon?: IconName;
  readonly customSvgIcon?: string;
  readonly minWidth?: number;
  readonly identity?: string | ((params: Readonly<Record<string, unknown>>, hostId: string) => string);
  readonly validateParams?: (raw: unknown) => PluginParamValidationResult;
  readonly fileTakeover?: {
    readonly extensions?: readonly string[];
    readonly fileNames?: readonly string[];
  };
  readonly render: (ctx: PluginPanelRenderContext) => JSX.Element;
}

/** Extensible seam for Ticket 10 deep interaction slots without rewriting `slots.ts`. */
export type PluginDeepSlotKind =
  | "command"
  | "action"
  | "keybinding"
  | "slashCommand"
  | "markdownMatcher"
  | "composerPill"
  | "composerItem"
  | "newWorkspaceItem"
  | "attachmentSource"
  | "timelineTransformer"
  | "timelineRenderer"
  | "codeBlockRenderer";

export interface PluginDeepSlotContribution {
  readonly kind: PluginDeepSlotKind;
  readonly id: string;
  readonly pluginId: string;
  readonly payload: unknown;
}

/** Deduplicated Sidebar entry combining multiple hosts installing the same `pluginId`. */
export interface DedupedSidebarEntry {
  readonly key: string;
  readonly pluginId: string;
  readonly id: string;
  readonly slot: "view" | "header" | "footer";
  readonly hostIds: readonly string[];
  readonly contribution: PluginSidebarItemContribution;
}

/** Persisted per-tab state record keyed strictly by `(hostId, pluginId, tabId)`. */
export interface PersistedPluginTabStateRecord {
  readonly state: Record<string, unknown>;
  readonly revision: number;
  readonly modified: boolean;
  readonly title?: string;
}

export const PLUGIN_TAB_STATE_STORAGE_KEY = "lyrel.plugin.tabState.v1";

const screensSignal = signal<PluginScreenContribution[]>([]);
const sidebarItemsSignal = signal<PluginSidebarItemContribution[]>([]);
const activeSidebarViewSignal = signal<ActivePluginSidebarView | null>(null);
const chatFooterItemsSignal = signal<PluginChatFooterItemContribution[]>([]);
const workspaceRowBadgesSignal = signal<PluginWorkspaceRowBadgeContribution[]>([]);
const panelsSignal = signal<PluginPanelContribution[]>([]);
const deepSlotsSignal = signal<PluginDeepSlotContribution[]>([]);

// Installed host map: pluginId -> PluginHostOption[]
const pluginHostsSignal = signal<Record<string, PluginHostOption[]>>({});
// Selected active host per pluginId for Host Switcher
const activePluginHostSignal = signal<Record<string, string>>({});
// Dynamic screen title overrides keyed by `${pluginId}:${screenId}`
const screenTitleOverridesSignal = signal<Record<string, string>>({});
// Isolated per-(hostId, pluginId, tabId) persisted tab state
const tabStatesSignal = signal<Record<string, PersistedPluginTabStateRecord>>({});

function slotKey(pluginId: string, id: string): string {
  return `${pluginId}:${id}`;
}

/** Canonical storage key isolating panel state strictly per `(hostId, pluginId, tabId)`. */
export function pluginTabStateKey(hostId: string, pluginId: string, tabId: string): string {
  return `${hostId}::${pluginId}::${tabId}`;
}

/** Extracts only URL query parameters prefixed with `param.` for plugin Screens. */
export function extractPluginScreenParams(
  query: Readonly<Record<string, string>> | undefined,
): Readonly<Record<string, string>> {
  const out: Record<string, string> = {};
  if (!query) return Object.freeze(out);
  for (const [k, v] of Object.entries(query)) {
    if (k.startsWith("param.") && k.length > "param.".length) {
      out[k.slice("param.".length)] = String(v);
    }
  }
  return Object.freeze(out);
}

/** Resolves a static or dynamic title safely. */
export function resolvePluginTitle<Ctx>(
  title: PluginDynamicTitle<Ctx>,
  ctx: Ctx,
  fallback: string,
): string {
  if (typeof title === "string") return title;
  try {
    const resolved = title(ctx);
    return typeof resolved === "string" && resolved.trim().length > 0 ? resolved : fallback;
  } catch {
    return fallback;
  }
}

// ---------------------------------------------------------------------------
// Screen & Settings Screen Registry
// ---------------------------------------------------------------------------

export function registerPluginScreen(contribution: PluginScreenContribution): () => void {
  const key = slotKey(contribution.pluginId, contribution.id);
  screensSignal.update((prev) => [
    ...prev.filter((item) => slotKey(item.pluginId, item.id) !== key),
    contribution,
  ]);
  return () => {
    screensSignal.update((prev) => prev.filter((item) => slotKey(item.pluginId, item.id) !== key));
  };
}

export function listPluginScreens(options?: { settingsOnly?: boolean }): readonly PluginScreenContribution[] {
  const all = screensSignal();
  if (options?.settingsOnly === true) {
    return all.filter((s) => s.isSettings === true);
  }
  if (options?.settingsOnly === false) {
    return all.filter((s) => s.isSettings !== true);
  }
  return all;
}

export function findPluginScreen(
  pluginId: string,
  screenId?: string,
): PluginScreenContribution | null {
  const all = screensSignal().filter((s) => s.pluginId === pluginId);
  if (all.length === 0) return null;
  if (!screenId) return all[0];
  return all.find((s) => s.id === screenId) ?? null;
}

export function setPluginScreenTitleOverride(pluginId: string, screenId: string, title: string): void {
  const key = slotKey(pluginId, screenId);
  screenTitleOverridesSignal.update((prev) => ({ ...prev, [key]: title }));
}

export function getPluginScreenTitleOverride(pluginId: string, screenId: string): string | null {
  return screenTitleOverridesSignal()[slotKey(pluginId, screenId)] ?? null;
}

// ---------------------------------------------------------------------------
// Sidebar Slots + Multi-Host Deduplication
// ---------------------------------------------------------------------------

export function registerPluginSidebarItem(contribution: PluginSidebarItemContribution): () => void {
  const key = `${contribution.pluginId}:${contribution.slot}:${contribution.id}`;
  sidebarItemsSignal.update((prev) => [
    ...prev.filter((item) => `${item.pluginId}:${item.slot}:${item.id}` !== key),
    contribution,
  ]);
  return () => {
    sidebarItemsSignal.update((prev) =>
      prev.filter((item) => `${item.pluginId}:${item.slot}:${item.id}` !== key),
    );
  };
}

export function registerPluginWorkspaceRowBadge(
  contribution: PluginWorkspaceRowBadgeContribution,
): () => void {
  const key = slotKey(contribution.pluginId, contribution.id);
  workspaceRowBadgesSignal.update((prev) => [
    ...prev.filter((item) => slotKey(item.pluginId, item.id) !== key),
    contribution,
  ]);
  return () => {
    workspaceRowBadgesSignal.update((prev) =>
      prev.filter((item) => slotKey(item.pluginId, item.id) !== key),
    );
  };
}

/**
 * Registers which hosts currently have `pluginId` installed so Sidebar
 * deduplicates same-`pluginId` entries across hosts and panels show Host Switcher.
 */
export function setPluginHosts(pluginId: string, hosts: readonly PluginHostOption[]): void {
  const deduped: PluginHostOption[] = [];
  const seen = new Set<string>();
  for (const h of hosts) {
    if (!h.hostId || seen.has(h.hostId)) continue;
    seen.add(h.hostId);
    deduped.push({ hostId: h.hostId, label: h.label, connected: Boolean(h.connected) });
  }
  pluginHostsSignal.update((prev) => ({
    ...prev,
    [pluginId]: deduped,
  }));
}

/** Returns all known hosts where `pluginId` is installed. */
export function hostsForPlugin(pluginId: string): readonly PluginHostOption[] {
  const explicit = pluginHostsSignal()[pluginId];
  if (explicit && explicit.length > 0) return explicit;
  const fallback = useLyrel().hosts;
  if (fallback.length === 0) return [];
  return fallback.map((h) => ({
    hostId: h.hostId,
    label: h.label,
    connected: h.state === "connected",
  }));
}

/** Gets the selected active host id for `pluginId`, defaulting to first connected host. */
export function activeHostForPlugin(pluginId: string, preferredHostId?: string | null): string {
  const available = hostsForPlugin(pluginId);
  const chosen = activePluginHostSignal()[pluginId];
  if (chosen && available.some((h) => h.hostId === chosen)) {
    return chosen;
  }
  if (preferredHostId && available.some((h) => h.hostId === preferredHostId)) {
    return preferredHostId;
  }
  return available.find((h) => h.connected)?.hostId ?? available[0]?.hostId ?? preferredHostId ?? "local";
}

/** Updates the active host selected by the panel header **Host Switcher**. */
export function setActiveHostForPlugin(pluginId: string, hostId: string): void {
  activePluginHostSignal.update((prev) => ({ ...prev, [pluginId]: hostId }));
}

/**
 * Returns deduplicated Sidebar entries for `slot`.
 * When multiple connected hosts install the same `pluginId`, exactly one
 * Sidebar entry is emitted with all owning `hostIds` aggregated.
 */
export function dedupedSidebarEntries(
  slot: "view" | "header" | "footer",
): readonly DedupedSidebarEntry[] {
  const items = sidebarItemsSignal()
    .filter((item) => item.slot === slot)
    .sort((a, b) => (a.order ?? 100) - (b.order ?? 100) || a.pluginId.localeCompare(b.pluginId));

  const seenPluginIds = new Set<string>();
  const out: DedupedSidebarEntry[] = [];

  for (const item of items) {
    // Deduplicate same `(pluginId, id)` across multiple hosts.
    const dedupKey = `${item.pluginId}:${item.slot}:${item.id}`;
    if (seenPluginIds.has(dedupKey)) continue;
    seenPluginIds.add(dedupKey);
    const hosts = hostsForPlugin(item.pluginId);
    out.push({
      key: dedupKey,
      pluginId: item.pluginId,
      id: item.id,
      slot: item.slot,
      hostIds: hosts.map((h) => h.hostId),
      contribution: item,
    });
  }
  return out;
}

/** Resolves the single-slot Workspace row badge (at most one badge per row). */
export function resolveWorkspaceRowPluginBadge(ctx: {
  hostId: string;
  workspaceId: string;
  cwd: string;
  labels: readonly string[];
}): { pluginId: string; label: string; tone: "default" | "success" | "warning" | "destructive" | "info" | "muted" } | null {
  const candidates = [...workspaceRowBadgesSignal()].sort(
    (a, b) => (a.order ?? 100) - (b.order ?? 100) || a.pluginId.localeCompare(b.pluginId),
  );
  for (const badge of candidates) {
    try {
      const result = badge.resolve(ctx);
      if (result && result.label.trim().length > 0) {
        return {
          pluginId: badge.pluginId,
          label: result.label,
          tone: result.tone ?? "info",
        };
      }
    } catch {
      // Isolate faulty plugin badge resolvers.
    }
  }
  return null;
}

// ---------------------------------------------------------------------------
// Workspace / Explorer / File Panels & Isolated Per-Tab Persisted State
// ---------------------------------------------------------------------------

export function registerPluginPanel(contribution: PluginPanelContribution): () => void {
  const key = slotKey(contribution.pluginId, contribution.id);
  panelsSignal.update((prev) => [
    ...prev.filter((item) => slotKey(item.pluginId, item.id) !== key),
    contribution,
  ]);
  return () => {
    panelsSignal.update((prev) => prev.filter((item) => slotKey(item.pluginId, item.id) !== key));
  };
}

export function listPluginPanels(location?: PluginPanelLocation): readonly PluginPanelContribution[] {
  const all = panelsSignal();
  if (!location) return all;
  return all.filter((p) => p.locations.includes(location));
}

export function findPluginPanel(
  pluginId: string,
  panelId: string,
): PluginPanelContribution | null {
  return panelsSignal().find((p) => p.pluginId === pluginId && p.id === panelId) ?? null;
}

/** Computes the deduplication identity key for a plugin panel instance. */
export function resolvePluginPanelIdentity(
  panel: PluginPanelContribution,
  hostId: string,
  params: Readonly<Record<string, unknown>>,
): string {
  if (typeof panel.identity === "function") {
    try {
      return panel.identity(params, hostId);
    } catch {
      return `${panel.pluginId}:${panel.id}:${hostId}`;
    }
  }
  if (typeof panel.identity === "string" && panel.identity.trim().length > 0) {
    return `${panel.pluginId}:${panel.identity}:${hostId}`;
  }
  return `${panel.pluginId}:${panel.id}:${hostId}`;
}

/** Matches a file path against registered plugin file takeover rules (exact basename or extension). */
export function resolveFileTakeoverPanel(filePath: string): PluginPanelContribution | null {
  const normalized = filePath.replace(/\\/g, "/");
  const baseName = normalized.slice(normalized.lastIndexOf("/") + 1).toLowerCase();
  const dotIdx = baseName.lastIndexOf(".");
  const ext = dotIdx >= 0 ? baseName.slice(dotIdx).toLowerCase() : "";

  for (const panel of panelsSignal()) {
    const takeover = panel.fileTakeover;
    if (!takeover) continue;
    if (takeover.fileNames?.some((name) => name.toLowerCase() === baseName)) {
      return panel;
    }
    if (
      ext &&
      takeover.extensions?.some((candidate) => {
        const clean = candidate.trim().toLowerCase();
        return clean === ext || (`.${clean}`) === ext;
      })
    ) {
      return panel;
    }
  }
  return null;
}

async function persistPluginTabStates(): Promise<void> {
  try {
    await Storage.setItem(PLUGIN_TAB_STATE_STORAGE_KEY, JSON.stringify(tabStatesSignal()));
  } catch {
    // Non-fatal in constrained storage environments.
  }
}

export async function hydratePluginTabStates(): Promise<void> {
  try {
    const raw = await Storage.getItem(PLUGIN_TAB_STATE_STORAGE_KEY);
    if (!raw) return;
    const parsed = JSON.parse(raw) as Record<string, PersistedPluginTabStateRecord>;
    if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
      tabStatesSignal.set(parsed);
    }
  } catch {
    // Ignore corrupt persisted tab state cache.
  }
}

/** Creates an isolated reactive `PluginPanelTabHandle` scoped to `(hostId, pluginId, tabId)`. */
export function getPluginTabHandle<T extends Record<string, unknown> = Record<string, unknown>>(
  hostId: string,
  pluginId: string,
  tabId: string,
  initialTitle: string,
  initialState?: T,
): PluginPanelTabHandle<T> {
  const key = pluginTabStateKey(hostId, pluginId, tabId);

  const readRecord = (): PersistedPluginTabStateRecord =>
    tabStatesSignal()[key] ?? {
      state: initialState ? { ...initialState } : {},
      revision: 0,
      modified: false,
      title: initialTitle,
    };

  const updateRecord = (
    updater: (prev: PersistedPluginTabStateRecord) => PersistedPluginTabStateRecord,
  ): void => {
    tabStatesSignal.update((all) => {
      const prev = all[key] ?? {
        state: initialState ? { ...initialState } : {},
        revision: 0,
        modified: false,
        title: initialTitle,
      };
      return {
        ...all,
        [key]: updater(prev),
      };
    });
    void persistPluginTabStates();
  };

  return Object.freeze({
    hostId,
    pluginId,
    tabId,
    state: () => Object.freeze({ ...readRecord().state }) as Readonly<T>,
    revision: () => readRecord().revision,
    modified: () => readRecord().modified,
    title: () => readRecord().title ?? initialTitle,
    setState: (next: T | ((prev: Readonly<T>) => T)) => {
      updateRecord((prev) => {
        const current = Object.freeze({ ...prev.state }) as Readonly<T>;
        const resolved = typeof next === "function" ? next(current) : next;
        return {
          ...prev,
          state: { ...resolved },
          revision: prev.revision + 1,
        };
      });
    },
    setModified: (modified: boolean) => {
      updateRecord((prev) => ({
        ...prev,
        modified: Boolean(modified),
        revision: prev.revision + 1,
      }));
    },
    setTitle: (nextTitle: string) => {
      updateRecord((prev) => ({
        ...prev,
        title: nextTitle,
        revision: prev.revision + 1,
      }));
    },
  });
}

// ---------------------------------------------------------------------------
// Ticket 10 Deep Interaction Slot Extension Seam
// ---------------------------------------------------------------------------

export function registerDeepSlot(contribution: PluginDeepSlotContribution): () => void {
  const key = `${contribution.kind}:${contribution.pluginId}:${contribution.id}`;
  deepSlotsSignal.update((prev) => [
    ...prev.filter((item) => `${item.kind}:${item.pluginId}:${item.id}` !== key),
    contribution,
  ]);
  return () => {
    deepSlotsSignal.update((prev) =>
      prev.filter((item) => `${item.kind}:${item.pluginId}:${item.id}` !== key),
    );
  };
}

export function listDeepSlots(kind?: PluginDeepSlotKind): readonly PluginDeepSlotContribution[] {
  const all = deepSlotsSignal();
  if (!kind) return all;
  return all.filter((item) => item.kind === kind);
}

// ---------------------------------------------------------------------------
// Shared Ref-Counted Session Observer Pool (for Embedded `AgentChat`)
// ---------------------------------------------------------------------------

interface SharedObserverEntry {
  refCount: number;
  subscribeCount: number;
  stop: () => void;
}

const sharedObservers = new Map<string, SharedObserverEntry>();
let observerAttachFactory: ((hostId: string, agentId: string) => () => void) | null = null;

/** Overrides the underlying observer attach factory (used by host bootstrap and tests). */
export function setSharedAgentObserverFactory(
  factory: ((hostId: string, agentId: string) => () => void) | null,
): void {
  observerAttachFactory = factory;
}

/** Acquires a ref-counted shared observer for `(hostId, agentId)`. */
export function acquireSharedAgentObserver(
  hostId: string,
  agentId: string,
): { release: () => void; sharedKey: string; refCount: number; subscribeCount: number } {
  const sharedKey = `${hostId}:${agentId}`;
  let entry = sharedObservers.get(sharedKey);
  if (!entry) {
    const stop = observerAttachFactory ? observerAttachFactory(hostId, agentId) : () => {};
    entry = { refCount: 1, subscribeCount: 1, stop };
    sharedObservers.set(sharedKey, entry);
  } else {
    entry.refCount += 1;
  }

  let released = false;
  return {
    sharedKey,
    refCount: entry.refCount,
    subscribeCount: entry.subscribeCount,
    release: () => {
      if (released) return;
      released = true;
      const current = sharedObservers.get(sharedKey);
      if (!current) return;
      current.refCount -= 1;
      if (current.refCount <= 0) {
        sharedObservers.delete(sharedKey);
        try {
          current.stop();
        } catch {
          // Ignore teardown errors.
        }
      }
    },
  };
}

/** Returns current ref-count stats for a shared `(hostId, agentId)` session observer. */
export function getSharedAgentObserverStats(
  hostId: string,
  agentId: string,
): { active: boolean; refCount: number; subscribeCount: number } {
  const entry = sharedObservers.get(`${hostId}:${agentId}`);
  if (!entry) {
    return { active: false, refCount: 0, subscribeCount: 0 };
  }
  return {
    active: true,
    refCount: entry.refCount,
    subscribeCount: entry.subscribeCount,
  };
}

// ---------------------------------------------------------------------------
// Plugin Cleanup & Reset
// ---------------------------------------------------------------------------

/** Returns the currently active plugin Sidebar view (`null` for default workspace list). */
export function getActivePluginSidebarView(): ActivePluginSidebarView | null {
  return activeSidebarViewSignal();
}

/** Selects a registered plugin Sidebar view as active (replacing the default workspace list). */
export function selectPluginSidebarView(pluginId: string, viewId: string): boolean {
  const exists = sidebarItemsSignal().some(
    (item) => item.slot === "view" && item.pluginId === pluginId && item.id === viewId,
  );
  if (!exists) return false;
  activeSidebarViewSignal.set({ pluginId, viewId });
  return true;
}

/** Restores the default built-in Sidebar workspace list. */
export function selectDefaultSidebarView(): void {
  activeSidebarViewSignal.set(null);
}

/** Toggles a plugin Sidebar view (switches to it if inactive, or back to default if active). */
export function togglePluginSidebarView(pluginId: string, viewId: string): boolean {
  const cur = activeSidebarViewSignal();
  if (cur && cur.pluginId === pluginId && cur.viewId === viewId) {
    activeSidebarViewSignal.set(null);
    return false;
  }
  return selectPluginSidebarView(pluginId, viewId);
}

/** Registers a per-agent chat footer item rendered before turn status in `AgentTimeline`. */
export function registerPluginChatFooterItem(contribution: PluginChatFooterItemContribution): () => void {
  const key = slotKey(contribution.pluginId, contribution.id);
  chatFooterItemsSignal.update((prev) => [
    ...prev.filter((item) => slotKey(item.pluginId, item.id) !== key),
    contribution,
  ]);
  return () => {
    chatFooterItemsSignal.update((prev) =>
      prev.filter((item) => slotKey(item.pluginId, item.id) !== key),
    );
  };
}

/** Lists all registered chat footer items sorted deterministically by `order` and `pluginId`. */
export function listPluginChatFooterItems(): readonly PluginChatFooterItemContribution[] {
  return [...chatFooterItemsSignal()].sort(
    (a, b) => (a.order ?? 100) - (b.order ?? 100) || a.pluginId.localeCompare(b.pluginId),
  );
}

/** Unregisters every slot contributed by `pluginId` (used on uninstall/rollback). */
export function unregisterPluginSlots(pluginId: string): void {
  screensSignal.update((prev) => prev.filter((item) => item.pluginId !== pluginId));
  sidebarItemsSignal.update((prev) => prev.filter((item) => item.pluginId !== pluginId));
  if (activeSidebarViewSignal()?.pluginId === pluginId) {
    activeSidebarViewSignal.set(null);
  }
  chatFooterItemsSignal.update((prev) => prev.filter((item) => item.pluginId !== pluginId));
  workspaceRowBadgesSignal.update((prev) => prev.filter((item) => item.pluginId !== pluginId));
  panelsSignal.update((prev) => prev.filter((item) => item.pluginId !== pluginId));
  deepSlotsSignal.update((prev) => prev.filter((item) => item.pluginId !== pluginId));
}

/** Builds a scoped screen render helper bound to `pluginId`. */
export function createScreenRenderContext(
  pluginId: string,
  screenId: string,
  hostId: string | null,
  rawQuery: Readonly<Record<string, string>> | undefined,
): PluginScreenRenderContext {
  const params = extractPluginScreenParams(rawQuery);
  return Object.freeze({
    pluginId,
    screenId,
    hostId,
    params,
    lyrel: () => useLyrel(),
    t: (key: string, p?: PluginTranslationParams) => translatePlugin(pluginId, key, p),
    setTitle: (nextTitle: string) => setPluginScreenTitleOverride(pluginId, screenId, nextTitle),
  });
}

/** Resets all slot registries, host mappings, tab states, and observer pools (for isolated tests). */
export function resetPluginSlots(): void {
  screensSignal.set([]);
  sidebarItemsSignal.set([]);
  activeSidebarViewSignal.set(null);
  chatFooterItemsSignal.set([]);
  workspaceRowBadgesSignal.set([]);
  panelsSignal.set([]);
  deepSlotsSignal.set([]);
  pluginHostsSignal.set({});
  activePluginHostSignal.set({});
  screenTitleOverridesSignal.set({});
  tabStatesSignal.set({});
  for (const entry of sharedObservers.values()) {
    try {
      entry.stop();
    } catch {
      // Ignore teardown errors.
    }
  }
  sharedObservers.clear();
  observerAttachFactory = null;
}

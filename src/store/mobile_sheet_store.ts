import { signal, type SheetDetent } from "nsh";
import { commandBus } from "../actions";
import { currentRoute, navigate, routesEqual, type AppRoute } from "../router";
import { COMPACT_VIEWPORT_MIN_WIDTH, type DockNode } from "../ui";
import { dockLayout } from "./shell_store";

/** Mobile compact 3-panel positions (Left / Center / Right). */
export type MobilePanel = "sidebar" | "workspace" | "info";

/** Ordered list of mobile compact panels for swipe & accessible navigation. */
export const MOBILE_PANELS: readonly MobilePanel[] = ["sidebar", "workspace", "info"];

/** Viewport width threshold (pt) switching from compact 3-panel shell to `SplitView`. */
export const MOBILE_TABLET_MIN_WIDTH = COMPACT_VIEWPORT_MIN_WIDTH;

/** Discriminator separating regular modal sheets from transient **Sheet tab** views. */
export type MobileSheetKind = "sheet" | "sheetTab";

/** Transient target rendered inside a **Sheet tab** (never inserted into persistent tabs). */
export type SheetTabTarget =
  | {
      readonly kind: "subagent";
      readonly subagentId: string;
      readonly title: string;
      readonly summary?: string;
    }
  | {
      readonly kind: "filePreview";
      readonly path: string;
      readonly title: string;
      readonly snippet?: string;
    }
  | {
      readonly kind: "custom";
      readonly key: string;
      readonly title: string;
      readonly description?: string;
    };

/** One entry inside the single global mobile **Sheet** stack. */
export interface MobileSheetEntry {
  readonly id: string;
  readonly kind: MobileSheetKind;
  readonly title: string;
  readonly description?: string;
  readonly detents: SheetDetent[];
  readonly target?: SheetTabTarget;
  readonly restoreFocus?: () => void;
}

export interface PushMobileSheetOptions {
  readonly id?: string;
  readonly title: string;
  readonly description?: string;
  readonly detents?: SheetDetent[];
  readonly restoreFocus?: () => void;
}

export interface PushMobileSheetTabOptions {
  readonly id?: string;
  readonly target: SheetTabTarget;
  readonly description?: string;
  readonly detents?: SheetDetent[];
  readonly restoreFocus?: () => void;
}

const DEFAULT_SHEET_DETENTS: SheetDetent[] = ["medium", "large"];
const SWIPE_DISTANCE_RATIO = 0.22;
const SWIPE_VELOCITY_THRESHOLD = 420;

const mobilePanelSignal = signal<MobilePanel>("workspace");
const mobileSheetsSignal = signal<MobileSheetEntry[]>([]);
const mobileNavHistorySignal = signal<AppRoute[]>([]);

let sheetCounter = 0;
const overlayRemovers = new Map<string, () => void>();

/** Returns whether a non-desktop viewport width should present tablet `SplitView`. */
export function isTabletViewport(width: number): boolean {
  return Number.isFinite(width) && width >= MOBILE_TABLET_MIN_WIDTH;
}

/** Returns the active compact mobile panel (`"sidebar" | "workspace" | "info"`). */
export function mobilePanel(): MobilePanel {
  return mobilePanelSignal();
}

/** Sets the active compact mobile panel. */
export function setMobilePanel(panel: MobilePanel): void {
  if (mobilePanelSignal() !== panel) {
    mobilePanelSignal.set(panel);
  }
}

/** Returns the horizontal panel index (`0` sidebar, `1` workspace, `2` info). */
export function mobilePanelIndex(panel: MobilePanel): number {
  const idx = MOBILE_PANELS.indexOf(panel);
  return idx >= 0 ? idx : 1;
}

/** Shifts the active mobile panel left (`-1`) or right (`+1`), clamped to valid bounds. */
export function stepMobilePanel(delta: -1 | 1): MobilePanel {
  const nextIdx = Math.max(
    0,
    Math.min(MOBILE_PANELS.length - 1, mobilePanelIndex(mobilePanelSignal()) + delta),
  );
  const next = MOBILE_PANELS[nextIdx];
  setMobilePanel(next);
  return next;
}

/**
 * Pure gesture-release snap decision for the 3-panel swipe container.
 * Positive `translationX` moves toward the left panel (`sidebar`);
 * negative `translationX` moves toward the right panel (`info`).
 */
export function resolveSwipeTargetPanel(
  current: MobilePanel,
  translationX: number,
  velocityX: number,
  panelWidth: number,
): MobilePanel {
  const idx = mobilePanelIndex(current);
  const width = panelWidth > 0 ? panelWidth : 390;
  const distThreshold = width * SWIPE_DISTANCE_RATIO;

  if (velocityX <= -SWIPE_VELOCITY_THRESHOLD || translationX <= -distThreshold) {
    return MOBILE_PANELS[Math.min(MOBILE_PANELS.length - 1, idx + 1)];
  }
  if (velocityX >= SWIPE_VELOCITY_THRESHOLD || translationX >= distThreshold) {
    return MOBILE_PANELS[Math.max(0, idx - 1)];
  }
  return current;
}

function collectDockNodePanels(node: DockNode, out: string[]): void {
  if (node.type === "tabs") {
    out.push(...node.panels);
    return;
  }
  for (const child of node.children) {
    collectDockNodePanels(child, out);
  }
}

/** Lists all panel IDs currently stored inside the persistent `DockArea` tab switcher. */
export function listPersistentDockPanelIds(): string[] {
  const layout = dockLayout();
  const ids: string[] = [];
  collectDockNodePanels(layout.center, ids);
  if (layout.left) collectDockNodePanels(layout.left.layout, ids);
  if (layout.right) collectDockNodePanels(layout.right.layout, ids);
  if (layout.bottom) collectDockNodePanels(layout.bottom.layout, ids);
  return ids;
}

/** Reactive list of all entries on the single global mobile **Sheet** stack (bottom → top). */
export function mobileSheets(): readonly MobileSheetEntry[] {
  return mobileSheetsSignal();
}

/** Reactive accessor for the topmost entry on the global **Sheet** stack. */
export function topMobileSheet(): MobileSheetEntry | null {
  const stack = mobileSheetsSignal();
  return stack.length > 0 ? stack[stack.length - 1] : null;
}

/** Reactive count of active transient **Sheet tab** views in the stack. */
export function mobileSheetTabCount(): number {
  return mobileSheetsSignal().filter((entry) => entry.kind === "sheetTab").length;
}

function removeSheetInternal(id: string): MobileSheetEntry | null {
  const stack = mobileSheetsSignal();
  const idx = stack.findIndex((item) => item.id === id);
  if (idx < 0) return null;

  const removed = stack[idx];
  const next = [...stack.slice(0, idx), ...stack.slice(idx + 1)];
  mobileSheetsSignal.set(next);

  const removeOverlay = overlayRemovers.get(id);
  if (removeOverlay) {
    overlayRemovers.delete(id);
    removeOverlay();
  }
  return removed;
}

function pushSheetEntry(entry: MobileSheetEntry): string {
  // Replace existing entry with the same id to avoid duplicate overlay registrations.
  if (mobileSheetsSignal().some((item) => item.id === entry.id)) {
    removeSheetInternal(entry.id);
  }

  mobileSheetsSignal.update((prev) => [...prev, entry]);

  const removeOverlay = commandBus.pushOverlay({
    id: `mobile-sheet:${entry.id}`,
    dismiss: () => {
      removeSheetInternal(entry.id);
    },
    restoreFocus: entry.restoreFocus,
  });
  overlayRemovers.set(entry.id, removeOverlay);
  return entry.id;
}

/** Pushes a regular modal sheet onto the single global **Sheet** stack. */
export function pushMobileSheet(options: PushMobileSheetOptions): string {
  const id = options.id ?? `sheet-${++sheetCounter}`;
  return pushSheetEntry({
    id,
    kind: "sheet",
    title: options.title,
    description: options.description,
    detents: options.detents ?? DEFAULT_SHEET_DETENTS,
    restoreFocus: options.restoreFocus,
  });
}

/**
 * Pushes a transient **Sheet tab** view (e.g. a **Subagent** or file preview)
 * onto the single global **Sheet** stack without inserting it into persistent tabs.
 */
export function pushMobileSheetTab(options: PushMobileSheetTabOptions): string {
  const id = options.id ?? `sheet-tab-${options.target.kind}-${++sheetCounter}`;
  return pushSheetEntry({
    id,
    kind: "sheetTab",
    title: options.target.title,
    description: options.description,
    detents: options.detents ?? DEFAULT_SHEET_DETENTS,
    target: options.target,
    restoreFocus: options.restoreFocus,
  });
}

/** Closes a specific sheet entry by ID (used by close buttons, backdrop press, and swipe dismiss). */
export function closeMobileSheet(id: string): boolean {
  const removed = removeSheetInternal(id);
  if (!removed) return false;
  removed.restoreFocus?.();
  return true;
}

/** Pops the topmost sheet from the global **Sheet** stack. */
export function popMobileSheet(): MobileSheetEntry | null {
  const top = topMobileSheet();
  if (!top) return null;
  const removed = removeSheetInternal(top.id);
  removed?.restoreFocus?.();
  return removed;
}

/** Clears every entry on the global **Sheet** stack and cleans up `OverlayStack` handles. */
export function clearMobileSheets(): void {
  const ids = mobileSheetsSignal().map((item) => item.id);
  for (const id of ids) {
    removeSheetInternal(id);
  }
  mobileSheetsSignal.set([]);
}

/** Reactive navigation history stack tracked for Android system back popping. */
export function mobileNavHistory(): readonly AppRoute[] {
  return mobileNavHistorySignal();
}

/** Reactive depth of the mobile navigation history stack. */
export function mobileNavDepth(): number {
  return mobileNavHistorySignal().length;
}

/** Navigates on mobile while pushing the prior route onto the back stack. */
export function navigateMobile(route: AppRoute): void {
  const prev = currentRoute();
  if (!routesEqual(prev, route)) {
    mobileNavHistorySignal.update((stack) => [...stack, prev]);
  }
  navigate(route);
}

/** Pops the top route from the mobile navigation history stack. */
export function popMobileNav(): boolean {
  const stack = mobileNavHistorySignal();
  if (stack.length === 0) return false;
  const prev = stack[stack.length - 1];
  mobileNavHistorySignal.set(stack.slice(0, -1));
  navigate(prev, { history: "replace" });
  return true;
}

/**
 * Android system back handler enforcing exact pop priority:
 * 1. Top overlay / **Sheet** (unified `commandBus` `OverlayStack` LIFO order)
 * 2. Return to Center panel (`"workspace"`)
 * 3. Pop navigation history stack
 *
 * Returns `true` when the press was handled, `false` when nothing remains to pop.
 */
export function handleMobileBack(): boolean {
  // 1. Top overlay / Sheet (includes CommandCenter Dialog and global Sheet / Sheet tab stack).
  if (commandBus.handleEscape()) {
    return true;
  }
  if (popMobileSheet() !== null) {
    return true;
  }

  // 2. Return from side panel (sidebar/info) back to center workspace panel.
  if (mobilePanelSignal() !== "workspace") {
    mobilePanelSignal.set("workspace");
    return true;
  }

  // 3. Pop mobile navigation stack.
  return popMobileNav();
}

/** Resets all mobile shell and sheet stack state (for isolated tests). */
export function resetMobileShellStore(): void {
  clearMobileSheets();
  mobilePanelSignal.set("workspace");
  mobileNavHistorySignal.set([]);
  sheetCounter = 0;
}

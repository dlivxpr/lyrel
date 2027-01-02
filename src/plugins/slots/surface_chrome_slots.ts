import { signal, type JSX } from "nsh";
import type { IconName } from "../../ui";
import { registerDeepSlot } from "../slots";
import type {
  PluginComposerDraftHandle,
  PluginNewWorkspaceHandle,
} from "./draft_workspace_handles";

export interface PluginWorkspaceHeaderMenuEntry {
  readonly id: string;
  readonly label: string;
  readonly icon?: IconName;
  readonly disabled?: boolean;
  readonly onSelect: (ctx: { hostId: string | null; workspaceId: string }) => void | Promise<void>;
}

export interface PluginWorkspaceHeaderButtonContribution {
  readonly id: string;
  readonly pluginId: string;
  readonly label: string;
  readonly icon?: IconName;
  readonly order?: number;
  readonly disabled?: () => boolean;
  readonly kind?: "action" | "menu" | "popover";
  readonly items?: readonly PluginWorkspaceHeaderMenuEntry[];
  readonly onPress?: (ctx: { hostId: string | null; workspaceId: string }) => void | Promise<void>;
  readonly renderPopover?: (ctx: {
    hostId: string | null;
    workspaceId: string;
    close: () => void;
  }) => JSX.Element;
}

export interface PluginComposerHeaderButtonContribution {
  readonly id: string;
  readonly pluginId: string;
  readonly label: string;
  readonly icon?: IconName;
  readonly order?: number;
  readonly disabled?: () => boolean;
  readonly onPress: (draft: PluginComposerDraftHandle) => void | Promise<void>;
}

export interface PluginComposerPillItemContribution {
  readonly id: string;
  readonly pluginId: string;
  readonly pillId: string;
  readonly label: string;
  readonly description?: string;
  readonly icon?: IconName;
  readonly disabled?: () => boolean;
  readonly onSelect: (draft: PluginComposerDraftHandle) => void | Promise<void>;
}

export interface PluginComposerPillContribution {
  readonly id: string;
  readonly pluginId: string;
  readonly label: string;
  readonly badge?: string | (() => string | null);
  readonly icon?: IconName;
  readonly order?: number;
  readonly disabled?: () => boolean;
  readonly items?: readonly Omit<PluginComposerPillItemContribution, "pluginId" | "pillId">[];
  readonly onPress?: (draft: PluginComposerDraftHandle) => void | Promise<void>;
}

export interface PluginComposerItemContribution {
  readonly id: string;
  readonly pluginId: string;
  readonly label: string;
  readonly order?: number;
  readonly disabled?: () => boolean;
  readonly render: (draft: PluginComposerDraftHandle) => JSX.Element;
}

export interface PluginNewWorkspaceItemContribution {
  readonly id: string;
  readonly pluginId: string;
  readonly label: string;
  readonly description?: string;
  readonly icon?: IconName;
  readonly order?: number;
  readonly disabled?: () => boolean;
  readonly onSelect: (handle: PluginNewWorkspaceHandle) => void | Promise<void>;
}

const workspaceHeaderButtonsSignal = signal<PluginWorkspaceHeaderButtonContribution[]>([]);
const composerHeaderButtonsSignal = signal<PluginComposerHeaderButtonContribution[]>([]);
const composerPillsSignal = signal<PluginComposerPillContribution[]>([]);
const composerPillItemsSignal = signal<PluginComposerPillItemContribution[]>([]);
const composerItemsSignal = signal<PluginComposerItemContribution[]>([]);
const newWorkspaceItemsSignal = signal<PluginNewWorkspaceItemContribution[]>([]);

export interface PluginWorkspaceHeaderButtonRegistration {
  (): void;
  readonly update: (
    patch: Partial<Omit<PluginWorkspaceHeaderButtonContribution, "id" | "pluginId">>,
  ) => void;
  readonly remove: () => void;
}

export function registerPluginWorkspaceHeaderButton(
  contribution: PluginWorkspaceHeaderButtonContribution,
): PluginWorkspaceHeaderButtonRegistration {
  const key = `${contribution.pluginId}:${contribution.id}`;
  workspaceHeaderButtonsSignal.update((prev) => [
    ...prev.filter((item) => `${item.pluginId}:${item.id}` !== key),
    contribution,
  ]);
  const disposeDeep = registerDeepSlot({
    kind: "composerItem",
    id: `workspaceHeader:${contribution.id}`,
    pluginId: contribution.pluginId,
    payload: Object.freeze({ id: contribution.id, label: contribution.label, role: "workspaceHeaderButton" }),
  });
  const remove = () => {
    disposeDeep();
    workspaceHeaderButtonsSignal.update((prev) =>
      prev.filter((item) => `${item.pluginId}:${item.id}` !== key),
    );
  };
  const update = (
    patch: Partial<Omit<PluginWorkspaceHeaderButtonContribution, "id" | "pluginId">>,
  ) => {
    workspaceHeaderButtonsSignal.update((prev) =>
      prev.map((item) =>
        `${item.pluginId}:${item.id}` === key ? { ...item, ...patch } : item,
      ),
    );
  };
  return Object.assign(remove, { update, remove });
}

export function updatePluginWorkspaceHeaderButton(
  pluginId: string,
  id: string,
  patch: Partial<Omit<PluginWorkspaceHeaderButtonContribution, "id" | "pluginId">>,
): void {
  const key = `${pluginId}:${id}`;
  workspaceHeaderButtonsSignal.update((prev) =>
    prev.map((item) =>
      `${item.pluginId}:${item.id}` === key ? { ...item, ...patch } : item,
    ),
  );
}

export function listPluginWorkspaceHeaderButtons(): readonly PluginWorkspaceHeaderButtonContribution[] {
  return [...workspaceHeaderButtonsSignal()].sort(
    (a, b) => (a.order ?? 100) - (b.order ?? 100) || a.pluginId.localeCompare(b.pluginId),
  );
}

export function registerPluginComposerHeaderButton(
  contribution: PluginComposerHeaderButtonContribution,
): () => void {
  const key = `${contribution.pluginId}:${contribution.id}`;
  composerHeaderButtonsSignal.update((prev) => [
    ...prev.filter((item) => `${item.pluginId}:${item.id}` !== key),
    contribution,
  ]);
  const disposeDeep = registerDeepSlot({
    kind: "composerItem",
    id: `header:${contribution.id}`,
    pluginId: contribution.pluginId,
    payload: Object.freeze({ id: contribution.id, label: contribution.label, role: "headerButton" }),
  });
  return () => {
    disposeDeep();
    composerHeaderButtonsSignal.update((prev) =>
      prev.filter((item) => `${item.pluginId}:${item.id}` !== key),
    );
  };
}

export function listPluginComposerHeaderButtons(): readonly PluginComposerHeaderButtonContribution[] {
  return [...composerHeaderButtonsSignal()].sort(
    (a, b) => (a.order ?? 100) - (b.order ?? 100) || a.pluginId.localeCompare(b.pluginId),
  );
}

export function registerPluginComposerPill(
  contribution: PluginComposerPillContribution,
): () => void {
  const key = `${contribution.pluginId}:${contribution.id}`;
  composerPillsSignal.update((prev) => [
    ...prev.filter((item) => `${item.pluginId}:${item.id}` !== key),
    contribution,
  ]);
  const disposeDeep = registerDeepSlot({
    kind: "composerPill",
    id: contribution.id,
    pluginId: contribution.pluginId,
    payload: Object.freeze({ id: contribution.id, label: contribution.label }),
  });
  return () => {
    disposeDeep();
    composerPillsSignal.update((prev) =>
      prev.filter((item) => `${item.pluginId}:${item.id}` !== key),
    );
  };
}

export function registerPluginComposerPillItem(
  contribution: PluginComposerPillItemContribution,
): () => void {
  const key = `${contribution.pluginId}:${contribution.pillId}:${contribution.id}`;
  composerPillItemsSignal.update((prev) => [
    ...prev.filter((item) => `${item.pluginId}:${item.pillId}:${item.id}` !== key),
    contribution,
  ]);
  const disposeDeep = registerDeepSlot({
    kind: "composerPill",
    id: `${contribution.pillId}:${contribution.id}`,
    pluginId: contribution.pluginId,
    payload: Object.freeze({ pillId: contribution.pillId, id: contribution.id, label: contribution.label }),
  });
  return () => {
    disposeDeep();
    composerPillItemsSignal.update((prev) =>
      prev.filter((item) => `${item.pluginId}:${item.pillId}:${item.id}` !== key),
    );
  };
}

export function listPluginComposerPills(): readonly PluginComposerPillContribution[] {
  return [...composerPillsSignal()].sort(
    (a, b) => (a.order ?? 100) - (b.order ?? 100) || a.pluginId.localeCompare(b.pluginId),
  );
}

export function listPluginComposerPillItems(
  pluginId: string,
  pillId: string,
): readonly PluginComposerPillItemContribution[] {
  const pill = composerPillsSignal().find((p) => p.pluginId === pluginId && p.id === pillId);
  const inline: PluginComposerPillItemContribution[] = (pill?.items ?? []).map((item) => ({
    ...item,
    pluginId,
    pillId,
  }));
  const external = composerPillItemsSignal().filter(
    (i) => i.pluginId === pluginId && i.pillId === pillId,
  );
  const seen = new Set<string>();
  const merged: PluginComposerPillItemContribution[] = [];
  for (const item of [...inline, ...external]) {
    if (seen.has(item.id)) continue;
    seen.add(item.id);
    merged.push(item);
  }
  return merged;
}

export function registerPluginComposerItem(
  contribution: PluginComposerItemContribution,
): () => void {
  const key = `${contribution.pluginId}:${contribution.id}`;
  composerItemsSignal.update((prev) => [
    ...prev.filter((item) => `${item.pluginId}:${item.id}` !== key),
    contribution,
  ]);
  const disposeDeep = registerDeepSlot({
    kind: "composerItem",
    id: contribution.id,
    pluginId: contribution.pluginId,
    payload: Object.freeze({ id: contribution.id, label: contribution.label, role: "item" }),
  });
  return () => {
    disposeDeep();
    composerItemsSignal.update((prev) =>
      prev.filter((item) => `${item.pluginId}:${item.id}` !== key),
    );
  };
}

export function listPluginComposerItems(): readonly PluginComposerItemContribution[] {
  return [...composerItemsSignal()].sort(
    (a, b) => (a.order ?? 100) - (b.order ?? 100) || a.pluginId.localeCompare(b.pluginId),
  );
}

export function registerPluginNewWorkspaceItem(
  contribution: PluginNewWorkspaceItemContribution,
): () => void {
  const key = `${contribution.pluginId}:${contribution.id}`;
  newWorkspaceItemsSignal.update((prev) => [
    ...prev.filter((item) => `${item.pluginId}:${item.id}` !== key),
    contribution,
  ]);
  const disposeDeep = registerDeepSlot({
    kind: "newWorkspaceItem",
    id: contribution.id,
    pluginId: contribution.pluginId,
    payload: Object.freeze({ id: contribution.id, label: contribution.label }),
  });
  return () => {
    disposeDeep();
    newWorkspaceItemsSignal.update((prev) =>
      prev.filter((item) => `${item.pluginId}:${item.id}` !== key),
    );
  };
}

export function listPluginNewWorkspaceItems(): readonly PluginNewWorkspaceItemContribution[] {
  return [...newWorkspaceItemsSignal()].sort(
    (a, b) => (a.order ?? 100) - (b.order ?? 100) || a.pluginId.localeCompare(b.pluginId),
  );
}

export function unregisterPluginSurfaceChromeSlots(pluginId: string): void {
  workspaceHeaderButtonsSignal.update((prev) => prev.filter((item) => item.pluginId !== pluginId));
  composerHeaderButtonsSignal.update((prev) => prev.filter((item) => item.pluginId !== pluginId));
  composerPillsSignal.update((prev) => prev.filter((item) => item.pluginId !== pluginId));
  composerPillItemsSignal.update((prev) => prev.filter((item) => item.pluginId !== pluginId));
  composerItemsSignal.update((prev) => prev.filter((item) => item.pluginId !== pluginId));
  newWorkspaceItemsSignal.update((prev) => prev.filter((item) => item.pluginId !== pluginId));
}

export function resetPluginSurfaceChromeSlots(): void {
  workspaceHeaderButtonsSignal.set([]);
  composerHeaderButtonsSignal.set([]);
  composerPillsSignal.set([]);
  composerPillItemsSignal.set([]);
  composerItemsSignal.set([]);
  newWorkspaceItemsSignal.set([]);
}

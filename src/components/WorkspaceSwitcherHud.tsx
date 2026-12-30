import { effect, keymap, lifecycle, platform, signal, Text, untracked, View, type JSX, type KeyEvent } from "nsh";
import { t } from "nsh/i18n";
import { commandBus } from "../actions";
import { cycleWorkspaceIndex, orderRecentWorkspaces, workspaceKey, workspaceVisits } from "../store/workspace_mru_store";
import { Button, Dialog, Icon } from "../ui";
import { findWorkspaceByIds, projectsMirror, workspacesMirror, type DirectoryWorkspaceView } from "./directory_state";

interface SwitcherState {
  readonly rows: readonly DirectoryWorkspaceView[];
  readonly index: number;
}

export interface WorkspaceSwitcher {
  state(): SwitcherState | null;
  step(direction: number): void;
  select(index: number): void;
  cancel(): void;
  release(event: KeyEvent): void;
}

export function createWorkspaceSwitcher(
  activeKey: () => string | null, openWorkspace: (workspace: DirectoryWorkspaceView) => void,
): WorkspaceSwitcher {
  const state = signal<SwitcherState | null>(null);
  const cancel = () => untracked(() => state.set(null));
  const select = (index: number) => {
    const row = state()?.rows[index];
    if (!row) return;
    cancel();
    const current = findWorkspaceByIds(row.hostId, row.workspaceId);
    if (current && !current.archivedAt) openWorkspace(current);
  };
  return {
    state,
    cancel,
    select,
    step: (direction) => {
      const current = state();
      if (current) {
        state.set({ ...current, index: cycleWorkspaceIndex(current.index, direction, current.rows.length) });
        return;
      }
      const rows = orderRecentWorkspaces(workspacesMirror(), workspaceVisits()).slice(0, 5);
      if (!rows.length) return;
      const index = rows.findIndex((row) => workspaceKey(row) === activeKey());
      state.set({ rows, index: index < 0 ? (direction > 0 ? 0 : rows.length - 1) : cycleWorkspaceIndex(index, direction, rows.length) });
    },
    release: (event) => {
      const current = state();
      if (!current) return;
      const key = event.key.toLowerCase();
      const modifierReleased = platform.os === "web" ? key === "alt" : key === "control" || key === "controlleft" || key === "controlright";
      if (event.cancelled) cancel();
      else if (modifierReleased) select(current.index);
    },
  };
}

export function WorkspaceSwitcherHud(props: { switcher: WorkspaceSwitcher }): JSX.Element {
  const open = () => props.switcher.state() !== null;
  effect(() => {
    if (!open()) return;
    let active = true;
    let closeOverlay: (() => void) | undefined;
    let stop: (() => void) | undefined;
    queueMicrotask(() => {
      if (!active) return;
      closeOverlay = commandBus.pushOverlay({ id: "workspace-switcher", dismiss: props.switcher.cancel });
      commandBus.setContextFlag("workspace_switcher", true);
      stop = keymap.bind({
        enter: () => props.switcher.select(props.switcher.state()?.index ?? -1),
        up: () => props.switcher.step(-1),
        down: () => props.switcher.step(1),
        ...Object.fromEntries([1, 2, 3, 4, 5].flatMap((n) => {
          const select = () => props.switcher.select(n - 1);
          return [[String(n), select], [`${platform.os === "web" ? "alt" : "ctrl"}+${n}`, select]];
        })),
      }, { scope: "app", forFocus: true });
    });
    return () => {
      active = false;
      stop?.();
      closeOverlay?.();
      commandBus.setContextFlag("workspace_switcher", false);
    };
  });
  effect(() => {
    const currentLifecycle = lifecycle();
    if (currentLifecycle !== "active") {
      queueMicrotask(() => {
        if (lifecycle() !== "active") props.switcher.cancel();
      });
    }
  });

  return (
    <Dialog
      testID="workspace-switcher-hud"
      open={open()}
      style={{ maxWidth: 480 }}
      accessibilityLabel={t("shortcutsV23.switchWorkspace")}
      onOpenChange={({ open: next }) => { if (!next) props.switcher.cancel(); }}
    >
      <View class="p-2" onKeyUp={props.switcher.release}>
        <Text role="header" class="px-2 py-2 text-sm font-semibold text-foreground">{t("shortcutsV23.switchWorkspace")}</Text>
        {() => props.switcher.state()?.rows.map((row, index) => {
          const project = projectsMirror().find((item) => item.hostId === row.hostId && item.projectId === row.projectId);
          const lastVisit = workspaceVisits().find((visit) => visit.key === workspaceKey(row))?.visitedAt;
          const minutes = lastVisit === undefined ? undefined : Math.max(0, Math.floor((Date.now() - lastVisit) / 60000));
          const elapsed = minutes === undefined ? "" : minutes === 0 ? t("shortcutsV23.justNow") : minutes < 60
            ? t("shortcutsV23.minutesAgo", { count: `${minutes}` }) : t("shortcutsV23.hoursAgo", { count: `${Math.floor(minutes / 60)}` });
          return (
            <Button
              testID={`workspace-switcher-row-${index + 1}`}
              variant="ghost"
              class={`h-[52px] w-full justify-start gap-2 ${props.switcher.state()?.index === index ? "bg-accent" : ""}`}
              onPress={() => props.switcher.select(index)}
            >
              <Icon name={row.branch ? "git-branch" : "folder"} size="sm" tone="muted-foreground" />
              <View class="min-w-0 flex-1 gap-0.5">
                <Text class="text-sm font-medium text-foreground">{row.title ?? row.displayName}</Text>
                <Text class="text-xs text-muted-foreground">{[project?.customName ?? project?.displayName, row.branch, row.hostLabel].filter(Boolean).join(" · ")}</Text>
              </View>
              {elapsed ? <Text class="text-xs text-muted-foreground">{elapsed}</Text> : null}
              <Text class="rounded border border-border px-1.5 py-0.5 font-mono text-xs text-muted-foreground">{index + 1}</Text>
            </Button>
          );
        })}
      </View>
    </Dialog>
  );
}

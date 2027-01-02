import { colorScheme, effect, keymap, lifecycle, platform, signal, Text, untracked, View, type JSX, type KeyEvent } from "nsh";
import { t } from "nsh/i18n";
import { commandBus } from "../actions";
import { cycleWorkspaceIndex, orderRecentWorkspaces, workspaceKey, workspaceVisits } from "../store/workspace_mru_store";
import {
  deriveIdentityColorId,
  Dialog,
  Icon,
  identityForeground,
  identityTint,
} from "../ui";
import { Shortcut } from "../ui/data";
import { projectInitials } from "./ProjectEditSheet";
import { findWorkspaceByIds, projectsMirror, workspacesMirror, type DirectoryWorkspaceView } from "../store/workspace_catalog_store";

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

  const rowsCount = () => props.switcher.state()?.rows.length ?? 0;

  return (
    <Dialog
      testID="workspace-switcher-hud"
      open={open()}
      style={{ width: 520, maxWidth: "95%" }}
      class="m-auto overflow-hidden rounded-xl border border-border-accent bg-surface-0 p-0 shadow-lg"
      backdropClass="bg-overlay-backdrop"
      accessibilityLabel={t("workspaceSwitcher.title")}
      onOpenChange={({ open: next }) => { if (!next) props.switcher.cancel(); }}
    >
      <View class="min-w-0" onKeyUp={props.switcher.release}>
        <View class="px-4 pt-3 pb-2">
          <Text role="header" class="text-xs font-medium text-muted-foreground">
            {t("workspaceSwitcher.title")}
          </Text>
        </View>

        <View class="gap-0.5 px-2 pb-2">
          {() => {
            const state = props.switcher.state();
            if (!state || state.rows.length === 0) {
              return (
                <View class="items-center justify-center px-4 py-6">
                  <Text class="text-sm text-muted-foreground">{t("workspaceSwitcher.empty")}</Text>
                </View>
              );
            }
            return state.rows.map((row, index) => {
              const project = projectsMirror().find(
                (item) => item.hostId === row.hostId && item.projectId === row.projectId,
              );
              const projectName = project?.customName ?? project?.displayName;
              const lastVisit = workspaceVisits().find((visit) => visit.key === workspaceKey(row))?.visitedAt;
              const minutes = lastVisit === undefined ? undefined : Math.max(0, Math.floor((Date.now() - lastVisit) / 60000));
              const elapsed = minutes === undefined ? "" : minutes === 0 ? t("shellShortcuts.justNow") : minutes < 60
                ? t("shellShortcuts.minutesAgo", { count: `${minutes}` }) : t("shellShortcuts.hoursAgo", { count: `${Math.floor(minutes / 60)}` });
              const selected = state.index === index;
              const colorId = project ? deriveIdentityColorId(`${project.hostId}:${project.projectId}`) : null;
              const metaParts = [projectName, row.branch, row.changeRequest ? `#${row.changeRequest.number}` : null, row.hostLabel].filter(Boolean);

              return (
                <View
                  testID={`workspace-switcher-row-${index + 1}`}
                  role="button"
                  accessibilityLabel={row.title ?? row.displayName}
                  class={`min-h-[52px] flex-row items-center gap-3 rounded-lg px-2 py-2 ${
                    selected ? "bg-surface-selected" : "hover:bg-surface-hover"
                  }`}
                  onPress={() => props.switcher.select(index)}
                >
                  {/* Leading 22x22 Project Icon or No-Project Folder */}
                  <View class="relative size-[22px] shrink-0 items-center justify-center">
                    {project && colorId ? (
                      <View
                        class="size-[22px] items-center justify-center rounded-md"
                        style={{ backgroundColor: identityTint(colorId, colorScheme()) }}
                      >
                        <Text
                          class="text-[11px] font-semibold"
                          style={{ color: identityForeground(colorId, colorScheme()) }}
                        >
                          {projectInitials(projectName ?? "").slice(0, 1)}
                        </Text>
                      </View>
                    ) : (
                      <Icon name="folder-dashed" size="sm" tone="muted-foreground" />
                    )}
                    {row.status === "running" || row.status === "waiting" || row.status === "failed" ? (
                      <View
                        class={`absolute -right-0.5 -bottom-0.5 size-2 rounded-full border border-surface-0 ${
                          row.status === "running"
                            ? "bg-status-dot-running"
                            : row.status === "waiting"
                              ? "bg-status-dot-warning"
                              : "bg-status-dot-danger"
                        }`}
                      />
                    ) : null}
                  </View>

                  <View class="min-w-0 flex-1 gap-0.5">
                    <Text class="truncate text-sm text-foreground">{row.title ?? row.displayName}</Text>
                    <Text class="truncate text-xs text-muted-foreground">
                      {metaParts.join(" · ")}
                    </Text>
                  </View>

                  <View class="shrink-0 flex-row items-center gap-2">
                    {elapsed ? (
                      <Text class="text-xs text-muted-foreground tabular-nums">{elapsed}</Text>
                    ) : null}
                    <Shortcut
                      testID={`workspace-switcher-keycap-${index + 1}`}
                      chord={String(index + 1)}
                      class={selected ? "border border-border-focus bg-surface-0" : "border border-border bg-surface-1"}
                    />
                  </View>
                </View>
              );
            });
          }}
        </View>

        {/* Paseo Footer Hint Bar */}
        {() =>
          rowsCount() > 0 ? (
            <View
              testID="workspace-switcher-footer"
              class="flex-row flex-wrap items-center justify-between gap-3 border-t border-border bg-surface-1 px-4 py-2"
            >
              <View class="flex-row items-center gap-3">
                <View class="flex-row items-center gap-1.5">
                  <Shortcut chord={t("workspaceSwitcher.hints.cycleKey")} />
                  <Text class="text-xs text-muted-foreground">{t("workspaceSwitcher.hints.cycle")}</Text>
                </View>
                {rowsCount() > 1 ? (
                  <View class="flex-row items-center gap-1.5">
                    <Shortcut chord={`1–${rowsCount()}`} />
                    <Text class="text-xs text-muted-foreground">{t("workspaceSwitcher.hints.jump")}</Text>
                  </View>
                ) : null}
              </View>
              <View class="flex-row items-center gap-3">
                <View class="flex-row items-center gap-1.5">
                  <Shortcut chord={t("workspaceSwitcher.hints.releaseKey", { modifier: platform.os === "web" ? "Alt" : "Ctrl" })} />
                  <Text class="text-xs text-muted-foreground">{t("workspaceSwitcher.hints.switch")}</Text>
                </View>
                <View class="flex-row items-center gap-1.5">
                  <Shortcut chord="Esc" />
                  <Text class="text-xs text-muted-foreground">{t("workspaceSwitcher.hints.cancel")}</Text>
                </View>
              </View>
            </View>
          ) : null
        }
      </View>
    </Dialog>
  );
}

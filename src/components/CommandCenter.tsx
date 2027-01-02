import { colorScheme, effect, keymap, linkedSignal, List, platform, signal, Text, View, windowSize, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { currentWindow } from "nsh/desktop";
import { HostRuntime, type ArchivedWorkspaceSummaryDto, type FsEntryDto, type HostApi } from "lyrel-native";
import { COMMAND_IDS, commandBus, formatShortcutLabel } from "../actions";
import type { ComposerModelChoice } from "../composer/RichComposer";
import { parseForgeStatus } from "../forge/response_normalizer";
import {
  activePluginTheme,
  applyPluginTheme,
  listPluginCommands,
  listPluginThemes,
  resetPluginTheme,
} from "../plugins";
import {
  commandCenterOpen,
  setShellStatusBanner,
  setThemePreset,
  themePreset,
} from "../store";
import { getEditorJumpTarget, getExplorerTreeState } from "../store/code_review_store";
import { getEditorDirtyPaths, getWorkspaceTabs } from "../store/editor_buffers_store";
import { getChangeRequestState } from "../store/repository_surface_store";
import { orderRecentWorkspaces, workspaceKey, workspaceVisits } from "../store/workspace_mru_store";
import { Button, Command, deriveIdentityColorId, Dialog, Icon, IconButton, identityForeground, identityTint, Input, PRESET_THEME_OPTIONS, ProviderIcon, SegmentedControl, type CommandItem, type IconName } from "../ui";
import { Shortcut } from "../ui/data";
import { projectInitials } from "./ProjectEditSheet";
import { COMMAND_CENTER_TABS, clearOverlayFocusRestore, closeCommandCenter, paletteRequest, takeOverlayFocusRestore, type CommandCenterChild, type CommandCenterTab } from "./command_center_state";
import { changeRequestQuery, fuzzyMatch, searchQuickOpenFiles } from "./command_center_search";
import { hostsMirror, projectsMirror, refreshDirectoryMirror, workspacesMirror, type DirectoryWorkspaceView } from "../store/workspace_catalog_store";

interface ArchiveRow {
  hostId: string;
  hostLabel: string;
  workspace: ArchivedWorkspaceSummaryDto;
}

interface AgentMatch {
  name: string;
  provider?: string;
  archived: boolean;
}

interface PaletteItem extends CommandItem {
  detail?: string;
  icon?: IconName;
  provider?: string;
  projectTile?: { hostId: string; projectId: string; name: string } | null;
  themeAccent?: { canvas: string; accent: string };
  shortcutLabel?: string;
  hasChildren?: boolean;
  keepOpen?: boolean;
  archive?: ArchiveRow;
  run?: () => void | Promise<void>;
}

interface CommandCenterProps {
  onOpenWorkspace: (workspace: DirectoryWorkspaceView) => void;
  activeWorkspace?: () => DirectoryWorkspaceView | null;
  onOpenFile?: (path: string) => void;
  modelChoices?: () => readonly ComposerModelChoice[];
  onRestored?: (hostId: string, workspaceId: string) => void;
}

function usingApi<T>(hostId: string, run: (api: HostApi) => Promise<T>): Promise<T> {
  return (async () => {
    const api = HostRuntime.getApi(hostId);
    try { return await run(api); } finally { api.dispose(); }
  })();
}

const MAX_RECENT_QUICK_OPEN_FILES = 24;
const MAX_RECENT_QUICK_OPEN_WORKSPACES = 64;
const recentQuickOpenFilesByWs = new Map<string, string[]>();

function recordRecentQuickOpenFile(workspaceId: string, filePath: string): void {
  const prev = recentQuickOpenFilesByWs.get(workspaceId) ?? [];
  const next = [filePath, ...prev.filter((p) => p !== filePath)].slice(
    0,
    MAX_RECENT_QUICK_OPEN_FILES,
  );
  if (recentQuickOpenFilesByWs.has(workspaceId)) {
    recentQuickOpenFilesByWs.delete(workspaceId);
  }
  recentQuickOpenFilesByWs.set(workspaceId, next);
  while (recentQuickOpenFilesByWs.size > MAX_RECENT_QUICK_OPEN_WORKSPACES) {
    const oldest = recentQuickOpenFilesByWs.keys().next().value;
    if (oldest === undefined) break;
    recentQuickOpenFilesByWs.delete(oldest);
  }
}

function collectQuickOpenContextFiles(workspaceId: string): {
  openTabs: string[];
  mruFiles: string[];
} {
  const tabs = getWorkspaceTabs(workspaceId).filter(
    (tab): tab is typeof tab & { path: string } =>
      tab.kind === "file" && typeof tab.path === "string" && tab.path.length > 0,
  );
  const activeTabPaths = tabs.filter((t) => t.active).map((t) => t.path);
  const inactiveTabPaths = tabs.filter((t) => !t.active).map((t) => t.path);
  const openTabs = [...activeTabPaths, ...inactiveTabPaths];

  const recent = recentQuickOpenFilesByWs.get(workspaceId) ?? [];
  const jumpPath = getEditorJumpTarget(workspaceId)?.path;
  const dirtyPaths = getEditorDirtyPaths(workspaceId);
  const selectedPath = getExplorerTreeState(workspaceId).selectedPath;
  const mruFiles = [
    ...recent,
    ...(jumpPath ? [jumpPath] : []),
    ...dirtyPaths,
    ...(selectedPath ? [selectedPath] : []),
  ];
  return { openTabs, mruFiles };
}

function MatchText(props: { label: string; query: string; detail?: boolean }): JSX.Element {
  const matches = fuzzyMatch(props.label, props.query);
  const textClass = props.detail ? "text-xs text-muted-foreground" : "text-sm text-foreground";
  if (!matches?.length) return <Text class={`truncate ${textClass}`}>{props.label}</Text>;
  const spans: Array<{ text: string; mark: boolean }> = [];
  const set = new Set(matches);
  for (let start = 0; start < props.label.length;) {
    const mark = set.has(start);
    let end = start + 1;
    while (end < props.label.length && set.has(end) === mark) end++;
    spans.push({ text: props.label.slice(start, end), mark });
    start = end;
  }
  return <View class="min-w-0 flex-row overflow-hidden">{spans.map(({ text, mark }) => <Text class={`truncate ${textClass} ${mark ? "font-semibold text-primary" : ""}`}>{text}</Text>)}</View>;
}

export function CommandCenter(props: CommandCenterProps): JSX.Element {
  const window = currentWindow();
  const open = () => commandCenterOpen() && paletteRequest().windowId === window.id;
  const resetOnRequest = <T,>(initial: T) => linkedSignal<T>(() => { paletteRequest(); return initial; });
  const query = resetOnRequest("");
  const tab = linkedSignal(() => paletteRequest().tab);
  const child = linkedSignal(() => paletteRequest().child);
  const rootQuery = resetOnRequest("");
  const path = resetOnRequest("");
  const archiveDetail = resetOnRequest<ArchiveRow | null>(null);
  const archives = signal<readonly ArchiveRow[]>([]);
  const archiveErrors = signal<readonly string[]>([]);
  const loadingArchives = signal(false);
  const files = signal<readonly FsEntryDto[]>([]);
  const loadingFiles = signal(false);
  const fileError = signal(false);
  const agents = signal<ReadonlyMap<string, AgentMatch[]>>(new Map());
  const restoring = signal<string | null>(null);
  const notice = resetOnRequest("");

  const close = () => { if (open()) closeCommandCenter(true); };
  const back = () => {
    if (path()) {
      path.set(path().split("/").slice(0, -1).join("/"));
      query.set("");
    } else {
      child.set(undefined);
      archiveDetail.set(null);
      query.set(rootQuery());
      notice.set("");
    }
  };
  const escape = () => {
    if (query()) query.set("");
    else if (child() || archiveDetail()) back();
    else close();
  };
  const selectTab = (next: CommandCenterTab) => {
    tab.set(next);
    child.set(undefined);
    archiveDetail.set(null);
    path.set("");
    notice.set("");
  };
  const enterChild = (next: CommandCenterChild) => {
    rootQuery.set(query());
    query.set("");
    path.set("");
    child.set(next);
  };

  effect(() => {
    if (!open()) return;
    let active = true;
    let stop: (() => void) | undefined;
    queueMicrotask(() => {
      if (!active) return;
      const stopOverlay = commandBus.pushOverlay({
        id: "command-center",
        dismiss: close,
        onEscape: escape,
        restoreFocus: () => {
          const restore = takeOverlayFocusRestore();
          if (restore) queueMicrotask(restore);
        },
      });
      const cycle = (direction: number) => {
        if (child() || archiveDetail()) return;
        const index = COMMAND_CENTER_TABS.indexOf(tab());
        selectTab(COMMAND_CENTER_TABS[(index + direction + COMMAND_CENTER_TABS.length) % COMMAND_CENTER_TABS.length]);
      };
      const stopCycle = keymap.bind({ tab: () => cycle(1), "shift+tab": () => cycle(-1) }, { scope: "app", overFocused: true, when: "always" });
      stop = () => { stopCycle(); stopOverlay(); };
    });
    return () => { active = false; stop?.(); };
  });

  effect(() => {
    if (!open() || child() || (tab() !== "all" && tab() !== "archived" && tab() !== "workspaces")) return;
    const hosts = hostsMirror().filter((host) => host.state === "connected");
    let active = true;
    queueMicrotask(() => {
      if (!active) return;
      loadingArchives.set(hosts.length > 0);
      archives.set([]);
      archiveErrors.set([]);
      agents.set(new Map());
      const jobs = hosts.map(async (host) => ({ host, rows: await usingApi(host.hostId, (api) => api.listArchivedWorkspaces(50, false)) }));
      void Promise.allSettled(jobs).then((results) => {
        if (!active) return;
        archives.set(results.flatMap((result) => result.status === "fulfilled" ? result.value.rows.map((workspace) => ({ hostId: result.value.host.hostId, hostLabel: result.value.host.label, workspace })) : []));
        archiveErrors.set(results.flatMap((result, index) => result.status === "rejected" ? [hosts[index].label] : []));
        loadingArchives.set(false);
      });
      void Promise.allSettled(hosts.map(async (host) => {
        const raw = await usingApi(host.hostId, (api) => api.listAgents(false, false));
        const payload = raw && typeof raw === "object" && "payload" in raw ? raw.payload : null;
        const rows = payload && typeof payload === "object"
          ? ("entries" in payload && Array.isArray(payload.entries) ? payload.entries : "agents" in payload && Array.isArray(payload.agents) ? payload.agents : []) : [];
        return { hostId: host.hostId, rows };
      })).then((results) => {
        if (!active) return;
        const next = new Map<string, AgentMatch[]>();
        for (const result of results) {
          if (result.status !== "fulfilled") continue;
          for (const agent of result.value.rows) {
            if (!agent || typeof agent !== "object" || typeof agent.workspaceId !== "string" || agent.internal || agent.background || agent.parentAgentId) continue;
            const name = agent.title ?? agent.name ?? agent.id;
            if (typeof name !== "string") continue;
            const key = workspaceKey({ hostId: result.value.hostId, workspaceId: agent.workspaceId });
            const entries = next.get(key) ?? [];
            entries.push({ name, provider: typeof agent.provider === "string" ? agent.provider : undefined, archived: Boolean(agent.archivedAt) });
            next.set(key, entries);
          }
        }
        agents.set(next);
      });
    });
    return () => { active = false; };
  });

  effect(() => {
    if (!open() || child() !== "files") return;
    const ws = props.activeWorkspace?.();
    const directory = path();
    const searchText = query().trim();
    const recursive = Boolean(searchText);
    let active = true;
    let debounceTimer: ReturnType<typeof setTimeout> | undefined;

    const runSearch = () => {
      if (!active) return;
      if (!ws) {
        files.set([]);
        fileError.set(false);
        loadingFiles.set(false);
        return;
      }
      const { openTabs, mruFiles } = collectQuickOpenContextFiles(ws.workspaceId);
      void usingApi(ws.hostId, (api) =>
        searchQuickOpenFiles({
          api,
          cwd: ws.cwd,
          path: directory,
          query: searchText,
          recursive,
          openTabs,
          mruFiles,
          limit: 60,
          active: () => active,
        }),
      )
        .then(
          (rows) => {
            if (active) {
              files.set(rows);
              fileError.set(false);
            }
          },
          () => {
            if (active) {
              files.set([]);
              fileError.set(true);
            }
          },
        )
        .finally(() => {
          if (active) loadingFiles.set(false);
        });
    };

    queueMicrotask(() => {
      if (!active) return;
      if (!ws || !recursive) files.set([]);
      fileError.set(false);
      loadingFiles.set(Boolean(ws));
      if (!ws) return;
      if (recursive) {
        debounceTimer = setTimeout(runSearch, 90);
      } else {
        runSearch();
      }
    });
    return () => {
      active = false;
      if (debounceTimer !== undefined) clearTimeout(debounceTimer);
    };
  });

  const restore = async (archive: ArchiveRow) => {
    if (restoring()) return;
    const id = workspaceKey({ hostId: archive.hostId, workspaceId: archive.workspace.workspaceId });
    restoring.set(id);
    notice.set("");
    try {
      await usingApi(archive.hostId, (api) => api.unarchiveWorkspace(archive.workspace.workspaceId));
      archives.update((rows) => rows.filter((entry) => entry.hostId !== archive.hostId || entry.workspace.workspaceId !== archive.workspace.workspaceId));
      archiveDetail.set(null);
      props.onRestored?.(archive.hostId, archive.workspace.workspaceId);
      const message = t("shell.archive.undoSuccess", { name: archive.workspace.title ?? archive.workspace.displayName });
      notice.set(message);
      setShellStatusBanner(message);
      void refreshDirectoryMirror();
    } catch (error) {
      notice.set(String(error));
    } finally {
      restoring.set(null);
    }
  };

  const items = (): PaletteItem[] => {
    const needle = query();
    const matches = (...text: Array<string | undefined | null>) => text.some((part) => part && fuzzyMatch(part, needle) !== null);
    const pane = child();
    const detail = archiveDetail();
    if (detail) {
      const id = workspaceKey({ hostId: detail.hostId, workspaceId: detail.workspace.workspaceId });
      return [
        { id: "archive:restore", label: t("shellShortcuts.restore", { name: detail.workspace.title ?? detail.workspace.displayName }), disabled: restoring() !== null, icon: "archive", keepOpen: true, run: () => restore(detail) },
        ...(agents().get(id) ?? []).filter((agent) => agent.archived && matches(agent.name)).map((agent, index) => ({ id: `agent:archive:${index}`, label: agent.name, provider: agent.provider, group: t("shellShortcuts.agents"), disabled: true })),
      ];
    }
    if (pane === "files") return files().filter((file) => !needle.trim() || matches(file.path)).map((file) => ({
      id: `file:${file.path}`, label: file.name, detail: file.path, icon: file.kind === "directory" ? "folder" : "file",
      keepOpen: file.kind === "directory", run: () => {
        if (file.kind === "directory") { path.set(file.path); query.set(""); }
        else {
          const activeWs = props.activeWorkspace?.();
          if (activeWs) recordRecentQuickOpenFile(activeWs.workspaceId, file.path);
          props.onOpenFile?.(file.path);
        }
      },
    }));
    if (pane === "themes") {
      const activePlugin = activePluginTheme();
      const builtins: PaletteItem[] = PRESET_THEME_OPTIONS.map((theme) => ({
        id: theme.id,
        label: t(theme.labelKey as Parameters<typeof t>[0]),
        checked: !activePlugin && theme.id === themePreset(),
        themeAccent: { canvas: theme.preview.canvas, accent: theme.preview.accent },
        run: () => {
          resetPluginTheme();
          setThemePreset(theme.id);
        },
      }));
      const pluginThemes: PaletteItem[] = listPluginThemes().map((pt) => {
        const key = `${pt.pluginId}:${pt.id}`;
        const vars = (pt.cssVars?.dark ?? pt.cssVars?.light ?? pt.cssVars?.theme ?? {}) as Record<string, unknown>;
        const themeAccent =
          typeof vars.background === "string" && typeof vars.primary === "string"
            ? { canvas: vars.background, accent: vars.primary }
            : undefined;
        return {
          id: `plugin-theme:${key}`,
          label: pt.label,
          detail: pt.pluginId,
          group: t("shellShortcuts.groupPlugins"),
          checked: activePlugin === key,
          themeAccent,
          run: () => {
            applyPluginTheme(pt.pluginId, pt.id);
          },
        };
      });
      return [...builtins, ...pluginThemes].filter((row) => matches(row.label, row.detail));
    }
    if (pane === "models") return (props.modelChoices?.() ?? []).filter((model) => matches(model.label, model.provider)).map((model) => ({
      id: model.id, label: model.label, detail: model.provider, provider: model.provider, checked: model.selected, run: model.select,
    }));
    commandBus.revision();
    const busCtx = commandBus.context();
    const isPluginContextActive = (ctx: "global" | "workspace" | "agent"): boolean => {
      if (ctx === "workspace") return Boolean(props.activeWorkspace?.() || busCtx.workspace);
      if (ctx === "agent") return Boolean(busCtx.agent);
      return true;
    };
    const allPluginCommands = listPluginCommands();
    const pluginCommands = allPluginCommands.filter((row) => {
      const def = commandBus.getCommand(row.canonicalId);
      return (!def || def.showInPalette !== false) && isPluginContextActive(row.context);
    });
    if (pane === "plugins") return pluginCommands.filter((row) => matches(row.label, row.pluginId)).map((row) => {
      const def = commandBus.getCommand(row.canonicalId);
      const shortcut = (def ? commandBus.effectiveShortcut(def) : undefined) ?? row.shortcut;
      return {
        id: row.canonicalId,
        label: row.label,
        group: row.pluginId,
        icon: "blocks",
        disabled: !def || !commandBus.canExecute(def.id, "palette"),
        shortcutLabel: formatShortcutLabel(shortcut),
        checked: def?.checked?.(),
      };
    });
    const root = tab();
    const all = root === "all";
    const empty = needle.trim() === "";
    const result: PaletteItem[] = [];
    if (all || root === "workspaces") {
      const request = changeRequestQuery(needle);
      const hosts = new Map(hostsMirror().map((host) => [host.hostId, host.serverId]));
      const projects = new Map(projectsMirror().map((project) => [`${project.hostId}:${project.projectId}`, project.customName ?? project.displayName]));
      const rows = orderRecentWorkspaces(workspacesMirror(), workspaceVisits());
      for (const ws of all && empty ? rows.slice(0, 3) : rows) {
        const id = workspaceKey(ws);
        const name = ws.title ?? ws.displayName;
        const project = projects.get(`${ws.hostId}:${ws.projectId}`);
        const agent = empty ? undefined : agents().get(id)?.find((item) => !item.archived && matches(item.name));
        const forge = request ? parseForgeStatus(getChangeRequestState(hosts.get(ws.hostId) ?? ws.hostId, ws.cwd).status) : null;
        const foundRequest = request && forge?.pullRequest?.number === request.number && forge.changeRequestNumberPrefix === request.prefix ? forge.pullRequest : null;
        if (request ? !foundRequest : !empty && !agent && !matches(name, project, ws.hostLabel, ws.branch, ws.cwd)) continue;
        result.push({
          id: `workspace:${id}`, label: name, group: all && empty ? t("shellShortcuts.recentWorkspaces") : t("shellShortcuts.workspaces"),
          detail: [agent?.name ?? foundRequest?.reference ?? project, ws.branch, ws.hostLabel].filter(Boolean).join(" · "),
          projectTile: ws.projectId ? { hostId: ws.hostId, projectId: ws.projectId, name: project ?? name } : null,
          icon: ws.pinned ? "pin" : ws.branch ? "git-branch" : "folder-dashed",
          provider: agent?.provider,
          run: () => props.onOpenWorkspace(ws),
        });
      }
    }
    if (all || root === "archived") {
      const sorted = [...archives()].sort((a, b) => (b.workspace.archivedAt ?? "").localeCompare(a.workspace.archivedAt ?? ""));
      const group = all && empty ? t("shellShortcuts.recentArchives") : t("shellShortcuts.archived");
      for (const row of all && empty ? sorted.slice(0, 2) : sorted) {
        const name = row.workspace.title ?? row.workspace.displayName;
        const id = workspaceKey({ hostId: row.hostId, workspaceId: row.workspace.workspaceId });
        const agent = empty ? undefined : agents().get(id)?.find((item) => item.archived && matches(item.name));
        if (!empty && !agent && !matches(name, row.workspace.branch, row.workspace.cwd, row.hostLabel)) continue;
        result.push({ id: `archive:${id}`, label: name, group, detail: [agent?.name, row.workspace.branch, row.hostLabel].filter(Boolean).join(" · "), icon: "archive", provider: agent?.provider, archive: row, keepOpen: true, run: () => { rootQuery.set(query()); query.set(""); archiveDetail.set(row); } });
      }
      if (all && empty) {
        result.push({
          id: "archives:all",
          label: t("shellShortcuts.allArchives"),
          group,
          icon: "archive",
          shortcutLabel: formatShortcutLabel("mod+y"),
          keepOpen: true,
          run: () => selectTab("archived"),
        });
      }
    }
    if (all || root === "actions") {
      commandBus.revision();
      const workspaceActions: PaletteItem[] = [];
      const generalActions: PaletteItem[] = [];
      for (const [view, icon] of [["files", "file"], ["models", "brain"], ["themes", "palette"], ["plugins", "blocks"]] as const) {
        const label = t(`shellShortcuts.${view}`);
        if ((!empty && !matches(label)) || (view === "files" && (!props.activeWorkspace?.() || !props.onOpenFile)) || (view === "models" && !props.modelChoices?.().length) || (view === "plugins" && !pluginCommands.length)) continue;
        const id = view === "files" ? COMMAND_IDS.commandCenterFiles : view === "models" ? COMMAND_IDS.composerModel : undefined;
        const def = id ? commandBus.getCommand(id) : undefined;
        const scoped = view === "models" || view === "files";
        (scoped ? workspaceActions : generalActions).push({
          id: `child:${view}`,
          label,
          icon,
          hasChildren: view === "files",
          shortcutLabel: def && formatShortcutLabel(commandBus.effectiveShortcut(def)),
          group: t(scoped ? "shellShortcuts.workspaceActions" : "shellShortcuts.actions"),
          keepOpen: true,
          run: () => enterChild(view),
        });
      }
      const pluginByCanonical = new Map(allPluginCommands.map((row) => [row.canonicalId, row]));
      for (const def of commandBus.listCommands()) {
        if (def.showInPalette === false || def.id === COMMAND_IDS.commandCenterOpen || def.disabled?.()) continue;
        const pluginMeta = pluginByCanonical.get(def.id);
        if (pluginMeta && !isPluginContextActive(pluginMeta.context)) continue;
        const label = def.label();
        if (!empty && !matches(label, def.group?.(), pluginMeta?.pluginId, ...(def.keywords?.() ?? []))) continue;
        const scoped = pluginMeta ? pluginMeta.context !== "global" : /^(workspace|agent|tab|terminal|file|diff|browser|composer)\./.test(def.id);
        (scoped ? workspaceActions : generalActions).push({
          id: def.id,
          label,
          detail: pluginMeta ? pluginMeta.pluginId : undefined,
          icon:
            pluginMeta
              ? "blocks"
              : def.id === "nav.plugins"
              ? "blocks"
              : def.id === COMMAND_IDS.navSchedules
                ? "calendar-clock"
                : def.id === COMMAND_IDS.agentNewTab
                  ? "square-pen"
                  : def.id === COMMAND_IDS.workspacePin
                    ? "pin"
                    : "command",
          group: pluginMeta
            ? t("shellShortcuts.groupPlugins")
            : t(scoped ? "shellShortcuts.workspaceActions" : "shellShortcuts.actions"),
          shortcutLabel: formatShortcutLabel(commandBus.effectiveShortcut(def)),
          checked: def.checked?.(),
        });
      }
      if (empty) {
        const wsPriority = (item: PaletteItem): number => {
          if (item.id === COMMAND_IDS.agentNewTab) return 0;
          if (item.id === "child:files") return 1;
          if (item.id === "git.commit" || item.id.includes("commit")) return 2;
          if (item.id === COMMAND_IDS.workspacePin) return 3;
          return 10;
        };
        const genPriority = (item: PaletteItem): number => {
          if (item.id === COMMAND_IDS.workspaceNew) return 0;
          return 10;
        };
        workspaceActions.sort((a, b) => wsPriority(a) - wsPriority(b));
        generalActions.sort((a, b) => genPriority(a) - genPriority(b));
      }
      result.push(...workspaceActions, ...generalActions);
    }
    return result;
  };

  const loading = () => child() === "files" ? loadingFiles() : !child() && !archiveDetail() && (tab() === "all" || tab() === "archived") && loadingArchives();
  const root = () => !child() && !archiveDetail();
  const placeholder = () => child() ? t(`shellShortcuts.${child()!}`) : t("shell.commandCenter.placeholder");
  const emptyLabel = () => fileError() && child() === "files" ? t("shellShortcuts.fileLoadError") : tab() === "archived" && !query() ? t("shellShortcuts.noArchives") : t("shell.commandCenter.empty");
  const tabs = () => <SegmentedControl testID="command-center-tabs" variant="pills" value={tab()} items={COMMAND_CENTER_TABS.map((value) => ({ value, label: t(`shellShortcuts.${value}`) }))} onChange={({ value }) => selectTab(value as CommandCenterTab)} />;
  const header = () => (
    <View class="flex-row items-center gap-2 px-2 py-2">
      <IconButton testID="command-center-back" icon="arrow-left" variant="ghost" size="sm" accessibilityLabel={t("shellShortcuts.back")} onPress={back} />
      <Text class="min-w-0 flex-1 truncate text-sm font-medium text-foreground">{path() || (child() ? t(`shellShortcuts.${child()!}`) : archiveDetail()?.workspace.title ?? archiveDetail()?.workspace.displayName)}</Text>
    </View>
  );
  const status = () => notice() || (archiveErrors().length && !child() ? t("shellShortcuts.archiveLoadError", { hosts: archiveErrors().join(", ") }) : "");
  const run = (row: PaletteItem | undefined) => {
    if (!row || row.disabled) return;
    if (!row.keepOpen) {
      clearOverlayFocusRestore();
      closeCommandCenter(false);
    }
    if (row.run) void row.run();
    else void commandBus.execute(row.id, "palette");
  };
  const rowContent = (row: PaletteItem) => (
    <View class="min-w-0 flex-1 flex-row items-center gap-2">
      {row.provider ? (
        <ProviderIcon provider={row.provider} size="sm" />
      ) : row.themeAccent ? (
        <View
          class="size-4 shrink-0 items-center justify-center rounded border border-border"
          style={{ backgroundColor: row.themeAccent.canvas }}
        >
          <View class="size-2 rounded-full" style={{ backgroundColor: row.themeAccent.accent }} />
        </View>
      ) : row.projectTile ? (
        <View
          class="size-4 shrink-0 items-center justify-center rounded"
          style={{ backgroundColor: identityTint(deriveIdentityColorId(`${row.projectTile.hostId}:${row.projectTile.projectId}`), colorScheme()) }}
        >
          <Text
            class="text-[10px] font-semibold"
            style={{ color: identityForeground(deriveIdentityColorId(`${row.projectTile.hostId}:${row.projectTile.projectId}`), colorScheme()) }}
          >
            {projectInitials(row.projectTile.name).slice(0, 1)}
          </Text>
        </View>
      ) : row.icon ? (
        <Icon name={row.icon} size="sm" tone="muted-foreground" />
      ) : null}
      <View class="min-w-0 flex-1 gap-0.5">
        <View class="min-w-0 flex-row items-center gap-1">
          <MatchText label={row.label} query={query()} />
          {row.hasChildren ? <Icon name="chevron-right" size="xs" tone="muted-foreground" /> : null}
        </View>
        {row.detail ? <MatchText label={row.detail} query={query()} detail /> : null}
      </View>
      {row.checked ? <Icon name="check" size="sm" tone="primary" /> : null}
      {row.shortcutLabel ? <Shortcut chord={row.shortcutLabel} /> : null}
    </View>
  );
  const restoreButton = (row: PaletteItem) => row.archive ? (
    <Button
      testID={`restore-${row.id}`}
      size="sm"
      variant="outline"
      disabled={restoring() !== null}
      accessibilityLabel={t("shellShortcuts.restore", { name: row.label })}
      class="shrink-0 px-2 py-0.5"
      onPress={() => void restore(row.archive!)}
    >
      <View class="flex-row items-center gap-1">
        <Icon name="rotate-ccw" size="xs" tone="muted-foreground" />
        <Text class="text-xs text-foreground">{t("workspace.route.recovery.unarchiveAction")}</Text>
      </View>
    </Button>
  ) : null;

  return (
    <Dialog
      testID="command-center-dialog"
      open={open()}
      animation="none"
      closeOnEscape={false}
      accessibilityLabel={t("shell.commandCenter.title")}
      class="flex flex-col overflow-hidden rounded-xl border border-border-accent bg-popover shadow-lg"
      style={platform.desktop ? {
        width: Math.min(640, Math.max(280, windowSize().width - 32)), maxWidth: 640,
        height: Math.min(560, Math.max(280, windowSize().height - 72)), marginTop: 48, marginBottom: "auto",
      } : { width: "100%", maxWidth: "100%", height: "100%" }}
      backdropClass="bg-overlay-backdrop"
      onOpenChange={({ open }) => { if (!open) close(); }}
    >
      {() => {
        if (!open()) return null;
        const rows = items();
        if (!platform.desktop) return (
          <View class="min-h-0 flex-1">
            {root() ? <View class="flex-row justify-end p-2"><IconButton icon="x" variant="ghost" accessibilityLabel={t("shellShortcuts.close")} onPress={close} /></View> : header()}
            <List
              testID="command-center-mobile-results"
              inverted
              class="min-h-0 flex-1"
              contentClass="p-2"
              each={rows}
              keyExtractor={(row) => row.id}
              empty={<Text class="p-4 text-center text-sm text-muted-foreground">{loading() ? t("shell.commandCenter.loading") : emptyLabel()}</Text>}
            >
              {(item, index) => (
                <View>
                  <View class="flex-row items-center gap-1">
                    <Button disabled={item().disabled} variant="ghost" class="min-w-0 flex-1 justify-start" onPress={() => run(item())}>{rowContent(item())}</Button>
                    {() => restoreButton(item())}
                  </View>
                  {() => item().group && rows[index() + 1]?.group !== item().group ? <Text role="header" class="px-2 pt-2 text-xs text-muted-foreground">{item().group}</Text> : null}
                </View>
              )}
            </List>
            <View class="shrink-0 gap-2 border-t border-border p-3">
              {status() ? <Text class="text-xs text-muted-foreground">{status()}</Text> : null}
              {root() ? tabs() : null}
              <Input testID="command-center-mobile-search" value={query()} accessibilityLabel={t("shell.commandCenter.placeholder")} placeholder={placeholder()} onChange={({ value }) => query.set(value)} onSubmit={() => run(rows.find((row) => !row.disabled))} />
            </View>
          </View>
        );
        const byId = new Map(rows.map((row) => [row.id, row]));
        return (
          <Command
            testID="command-center-command"
            items={rows}
            query={query()}
            filterable={false}
            loading={loading()}
            autoFocus
            placeholder={placeholder()}
            searchAccessibilityLabel={t("shell.commandCenter.placeholder")}
            accessibilityLabel={t("shell.commandCenter.title")}
            class="min-h-0 flex-1 rounded-none border-0 bg-popover"
            searchBarClass="flex-wrap"
            searchPrefix={<View />}
            searchSuffix={root() ? <View class="w-full pt-1">{tabs()}</View> : loading() ? <Icon name="loader" size="sm" tone="muted-foreground" /> : <View />}
            header={!root() ? header() : undefined}
            listClass="min-h-0 flex-1 max-h-full"
            empty={<Text class="px-3 py-6 text-center text-sm text-muted-foreground">{emptyLabel()}</Text>}
            footer={status() || loading() ? (
              <View class="gap-1 border-t border-border bg-popover px-3 py-2">
                {status() ? <Text class="text-xs text-muted-foreground">{status()}</Text> : null}
                {loading() ? (
                  <Text class="text-xs text-muted-foreground">{t("shell.commandCenter.loading")}</Text>
                ) : null}
              </View>
            ) : undefined}
            renderItem={(entry) => {
              const row = byId.get(entry.id);
              return row ? <View class="min-w-0 flex-1 flex-row items-center gap-2">{rowContent(row)}{restoreButton(row)}</View> : null;
            }}
            onQueryChange={({ query: value }) => query.set(value)}
            onCancel={escape}
            onSelect={({ id }) => run(byId.get(id))}
          />
        );
      }}
    </Dialog>
  );
}

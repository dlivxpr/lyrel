import { List, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { HostRuntime } from "lyrel-native";
import { COMMAND_IDS, commandBus } from "../actions";
import { isMultiWindowSupported, navigate } from "../router";
import { reopenOnboarding } from "../onboarding";
import {
  getHostBadgeMode,
  hostFilter,
  resolveHostBadgeMode,
  resolveLabelsForWorkspace,
  setHostFilter,
  setShowHostBadges,
  setSidebarSearch,
  setSidebarSortMode,
  showHostBadges,
  sidebarSearch,
  sidebarSortMode,
  sortWorkspaces,
  uiFontFamily,
  uiFontSize,
} from "../store";
import {
  Button,
  ContextMenu,
  Icon,
  IconButton,
  Input,
  LabelChip,
  Menu,
  MenuItem,
  MenuSeparator,
  Popover,
  Select,
  Separator,
  Spinner,
  Switch,
  WindowDragBar,
} from "../ui";
import { UsageSidebarItem } from "../usage";
import { workspaceServiceHealthSummary } from "../automation/scripts";
import {
  dedupedSidebarEntries,
  resolveWorkspaceRowPluginBadge,
  translatePlugin,
} from "../plugins";
import {
  directoryLoading,
  hostsMirror,
  mergedLabelsMirror,
  projectsMirror,
  refreshDirectoryMirror,
  selectedWorkspaceKey,
  workspacesMirror,
  type DirectoryProjectView,
  type DirectoryWorkspaceView,
} from "./directory_state";

export interface SidebarProps {
  /** Called when a user opens a workspace row. */
  onOpenWorkspace: (ws: DirectoryWorkspaceView) => void;
  /** Called when a user triggers "Open in new window" (desktop only). */
  onOpenWorkspaceInNewWindow?: (ws: DirectoryWorkspaceView) => void;
  /** Called when a user copies a workspace deep link. */
  onCopyWorkspaceLink?: (ws: DirectoryWorkspaceView) => void;
  /** Called when a user archives a workspace. */
  onArchiveWorkspace?: (ws: DirectoryWorkspaceView) => void;
  /** Called when a user clicks New Workspace (`+` in header or inside a project group). */
  onNewWorkspace?: (projectId?: string | null) => void;
  /** Called when a user clicks Add Project. */
  onAddProject?: () => void;
  /** Called when a user opens the Archived Workspaces dialog. */
  onOpenArchived?: () => void;
  /** Called when a user toggles the sidebar closed. */
  onToggleSidebar?: () => void;
  /** Whether the sidebar occupies the top-left window corner (adds macOS traffic light inset). */
  safeLeft?: boolean;
}

const NO_PROJECT_GROUP_ID = "__no_project__";

/** Discriminated row item fed to the virtualized Sidebar `<List>` (STD-11). */
export type SidebarFlatRow =
  | {
      readonly kind: "groupHeader";
      readonly key: string;
      readonly groupId: string;
      readonly title: string;
      readonly isNoProject: boolean;
      readonly projectId: string | null;
    }
  | {
      readonly kind: "workspace";
      readonly key: string;
      readonly ws: DirectoryWorkspaceView;
      readonly indented: boolean;
    }
  | {
      readonly kind: "emptyWorkspaces";
      readonly key: string;
    }
  | {
      readonly kind: "emptyFiltered";
      readonly key: string;
    };

/**
 * Pure flattened row builder for the virtualized Sidebar `<List>`.
 * Keeps collapsed group state strictly keyed by `${hostId}:${projectId}` (domain `groupId`).
 */
export function buildSidebarFlatRows(
  rows: readonly DirectoryWorkspaceView[],
  projects: readonly DirectoryProjectView[],
  grouped: boolean,
  collapsedGroups: Readonly<Record<string, boolean>>,
  noProjectLabel: string,
  hasActiveFilter = false,
): SidebarFlatRow[] {
  if (rows.length === 0 && hasActiveFilter) {
    return [{ kind: "emptyFiltered", key: "empty:filtered" }];
  }
  if (!grouped) {
    if (rows.length === 0) {
      return [{ kind: "emptyWorkspaces", key: "empty:all" }];
    }
    return rows.map((ws) => ({
      kind: "workspace",
      key: `ws:${ws.hostId}:${ws.workspaceId}`,
      ws,
      indented: false,
    }));
  }

  const projectMap = new Map<string, DirectoryProjectView>();
  for (const p of projects) {
    projectMap.set(`${p.hostId}:${p.projectId}`, p);
  }
  const byProject = new Map<string, DirectoryWorkspaceView[]>();
  const noProjectRows: DirectoryWorkspaceView[] = [];
  for (const ws of rows) {
    const pKey = ws.projectId ? `${ws.hostId}:${ws.projectId}` : null;
    if (pKey && projectMap.has(pKey)) {
      const bucket = byProject.get(pKey) ?? [];
      bucket.push(ws);
      byProject.set(pKey, bucket);
    } else {
      noProjectRows.push(ws);
    }
  }

  if (rows.length === 0 && projects.length === 0) {
    return [{ kind: "emptyWorkspaces", key: "empty:all" }];
  }
  const out: SidebarFlatRow[] = [];
  for (const p of projects) {
    const pKey = `${p.hostId}:${p.projectId}`;
    const pRows = byProject.get(pKey) ?? [];
    out.push({
      kind: "groupHeader",
      key: `grp:${p.hostId}:${p.projectId}`,
      groupId: pKey,
      title: p.customName ?? p.displayName,
      isNoProject: false,
      projectId: p.projectId,
    });
    if (!collapsedGroups[pKey] && !collapsedGroups[p.projectId]) {
      for (const ws of pRows) {
        out.push({
          kind: "workspace",
          key: `ws:${ws.hostId}:${ws.workspaceId}`,
          ws,
          indented: true,
        });
      }
    }
  }
  if (noProjectRows.length > 0 || projects.length === 0) {
    out.push({
      kind: "groupHeader",
      key: `grp:${NO_PROJECT_GROUP_ID}`,
      groupId: NO_PROJECT_GROUP_ID,
      title: noProjectLabel,
      isNoProject: true,
      projectId: null,
    });
    if (!collapsedGroups[NO_PROJECT_GROUP_ID]) {
      for (const ws of noProjectRows) {
        out.push({
          kind: "workspace",
          key: `ws:${ws.hostId}:${ws.workspaceId}`,
          ws,
          indented: true,
        });
      }
    }
  }
  return out;
}

function formatRelativeTime(iso: string | null | undefined): string {
  if (!iso) return "";
  const ms = Date.parse(iso);
  if (!Number.isFinite(ms)) return "";
  const diffSec = Math.max(0, Math.floor((Date.now() - ms) / 1000));
  if (diffSec < 60) return "now";
  const mins = Math.floor(diffSec / 60);
  if (mins < 60) return `${mins}m`;
  const hrs = Math.floor(mins / 60);
  if (hrs < 24) return `${hrs}h`;
  const days = Math.floor(hrs / 24);
  if (days < 30) return `${days}d`;
  const months = Math.floor(days / 30);
  return `${months}mo`;
}

/** Single-slot **Service** health indicator rendered on each Sidebar **Workspace** row. */
export function WorkspaceServiceSlot(props: {
  rowId: string;
  hostId: string;
  workspaceId: string;
  fallbackHealth: DirectoryWorkspaceView["serviceHealth"];
}): JSX.Element {
  return (
    <>
      {() => {
        const liveHealth = workspaceServiceHealthSummary(
          props.workspaceId,
          props.hostId,
        );
        const fallback = props.fallbackHealth;
        const effective =
          liveHealth !== "idle"
            ? liveHealth
            : fallback === "error"
              ? "unhealthy"
              : fallback === "warning"
                ? "pending"
                : fallback;
        const ariaLabel =
          effective === "unhealthy"
            ? t("scripts.sidebar.unhealthyAlert")
            : effective === "pending"
              ? t("scripts.sidebar.pendingStatus")
              : effective === "healthy"
                ? t("shell.sidebar.serviceHealthy")
                : t("shell.sidebar.serviceIdle");

        return (
          <View
            testID={`${props.rowId}-service-slot`}
            accessibilityLabel={ariaLabel}
            class="size-3 shrink-0 items-center justify-center"
          >
            {effective === "unhealthy" ? (
              <Icon
                testID={`${props.rowId}-service-alert`}
                name="alert-triangle"
                size="sm"
                tone="destructive"
                accessibilityLabel={ariaLabel}
              />
            ) : (
              <View
                class={
                  effective === "healthy"
                    ? "size-1.5 rounded-full bg-status-dot-success"
                    : effective === "pending"
                      ? "size-1.5 rounded-full bg-status-dot-warning"
                      : "size-1.5 rounded-full bg-muted-foreground/45"
                }
              />
            )}
          </View>
        );
      }}
    </>
  );
}

/**
 * Paseo-aligned full-height Left Sidebar:
 * - Top 40px draggable bar: `[PanelLeft]` left, `[Search]` + `[Plus]` right
 * - `工作区` section header + `[SlidersHorizontal]` Display Preferences popover
 * - Collapsible Project groups (`无项目` + user projects with `+` quick create)
 * - Clean single-line Workspace rows (status dot + title + relative timestamp)
 * - Pinned footer: `UsageSidebarItem` (`使用情况`) + compact icon strip
 *   (`[FolderPlus]`, `[Server]`, `[CalendarClock]`, `[Archive]` ... `[HelpCircle]`, `[Settings]`)
 */
export function Sidebar(props: SidebarProps): JSX.Element {
  const displayPrefsOpen = signal(false);
  const hostsPopoverOpen = signal(false);
  const groupByProject = signal(true);
  const collapsedGroups = signal<Record<string, boolean>>({});
  const connectingHostId = signal<string | null>(null);

  const hosts = () => hostsMirror();
  const visibleHosts = () => {
    const filter = hostFilter();
    const all = hosts();
    if (!filter) return all;
    return all.filter((h) => h.hostId === filter);
  };
  const visibleHostCount = () => visibleHosts().length;

  const filteredWorkspaces = (): DirectoryWorkspaceView[] => {
    const filterHost = hostFilter();
    const query = sidebarSearch().trim().toLowerCase();
    const raw = workspacesMirror().filter((ws) => {
      if (filterHost && ws.hostId !== filterHost) return false;
      if (query) {
        const hay = `${ws.title ?? ""} ${ws.displayName} ${ws.cwd} ${ws.hostLabel} ${ws.labels.join(" ")}`.toLowerCase();
        if (!hay.includes(query)) return false;
      }
      return true;
    });
    return sortWorkspaces(raw, sidebarSortMode());
  };

  const toggleGroupCollapsed = (groupId: string) => {
    collapsedGroups.update((prev) => ({
      ...prev,
      [groupId]: !prev[groupId],
    }));
  };

  const renderWorkspaceRow = (ws: DirectoryWorkspaceView): JSX.Element => {
    const rowId = `sidebar-ws-${ws.hostId}-${ws.workspaceId}`;
    const wsKey = `${ws.hostId}:${ws.workspaceId}`;
    const selected = selectedWorkspaceKey() === wsKey;
    const badgeMode = resolveHostBadgeMode(
      visibleHostCount(),
      showHostBadges(),
      getHostBadgeMode(ws.hostId),
    );
    const resolvedLabels = resolveLabelsForWorkspace(
      ws.hostId,
      ws.labels,
      mergedLabelsMirror(),
    );
    const pluginBadge = resolveWorkspaceRowPluginBadge({
      hostId: ws.hostId,
      workspaceId: ws.workspaceId,
      cwd: ws.cwd,
      labels: ws.labels,
    });
    const timeText = formatRelativeTime(ws.lastUserMessageAt ?? ws.updatedAt);

    return (
      <ContextMenu
        trigger={
          <Button
            testID={`${rowId}-trigger`}
            variant="ghost"
            size="sm"
            selected={selected}
            class={`min-h-8 w-full justify-start rounded-md px-2 py-1 ${
              selected
                ? "bg-sidebar-accent text-sidebar-accent-foreground"
                : "text-sidebar-foreground/85 hover:bg-sidebar-accent/55 hover:text-sidebar-accent-foreground"
            }`}
            accessibilityLabel={ws.title ?? ws.displayName}
            onPress={() => props.onOpenWorkspace(ws)}
          >
            <View testID={rowId} class="min-w-0 flex-1 flex-row items-center gap-2">
              <WorkspaceServiceSlot
                rowId={rowId}
                hostId={ws.hostId}
                workspaceId={ws.workspaceId}
                fallbackHealth={ws.serviceHealth}
              />

              <View class="min-w-0 flex-1 gap-0.5">
                <View class="min-w-0 flex-row items-center gap-1.5">
                  <Text
                    style={{
                      fontSize: Math.max(11, uiFontSize() - 1),
                      ...(uiFontFamily() ? { fontFamily: uiFontFamily() } : {}),
                    }}
                    class={`min-w-0 flex-1 truncate ${
                      selected
                        ? "font-medium text-sidebar-accent-foreground"
                        : "text-sidebar-foreground"
                    }`}
                  >
                    {ws.title ?? ws.displayName}
                  </Text>
                  {badgeMode === "name" ? (
                    <Text
                      testID={`${rowId}-host-badge`}
                      class="shrink-0 rounded bg-sidebar-accent px-1.5 py-0.5 text-xs font-medium text-muted-foreground"
                    >
                      {ws.hostLabel}
                    </Text>
                  ) : badgeMode === "icon" ? (
                    <View
                      testID={`${rowId}-host-badge-icon`}
                      accessibilityLabel={ws.hostLabel}
                    >
                      <Icon name="laptop" size="sm" tone="muted-foreground" />
                    </View>
                  ) : null}
                  {pluginBadge ? (
                    <Text
                      testID={`${rowId}-plugin-badge`}
                      class="shrink-0 rounded bg-sidebar-accent px-1 py-0.5 text-xs text-muted-foreground"
                    >
                      {pluginBadge.label}
                    </Text>
                  ) : null}
                </View>

                {resolvedLabels.length > 0 ? (
                  <View class="flex-row flex-wrap items-center gap-1 pt-0.5">
                    {resolvedLabels.map((lbl) => (
                      <LabelChip
                        testID={`${rowId}-label-${lbl.name}`}
                        name={lbl.name}
                        color={lbl.color}
                      />
                    ))}
                  </View>
                ) : null}
              </View>

              {timeText ? (
                <Text class="shrink-0 text-xs text-muted-foreground tabular-nums">
                  {timeText}
                </Text>
              ) : null}
            </View>
          </Button>
        }
      >
        <MenuItem onSelect={() => props.onOpenWorkspace(ws)}>
          {t("shell.sidebar.openWorkspace")}
        </MenuItem>
        {isMultiWindowSupported() && props.onOpenWorkspaceInNewWindow ? (
          <MenuItem onSelect={() => props.onOpenWorkspaceInNewWindow?.(ws)}>
            {t("shell.workspaceView.openNewWindow")}
          </MenuItem>
        ) : null}
        {props.onCopyWorkspaceLink ? (
          <MenuItem onSelect={() => props.onCopyWorkspaceLink?.(ws)}>
            {t("shell.workspaceView.copyDeepLink")}
          </MenuItem>
        ) : null}
        {props.onArchiveWorkspace ? (
          <>
            <MenuSeparator />
            <MenuItem
              destructive
              onSelect={() => props.onArchiveWorkspace?.(ws)}
            >
              {t("shell.sidebar.contextArchive")}
            </MenuItem>
          </>
        ) : null}
      </ContextMenu>
    );
  };

  const handleToggleHostConnect = async (hostId: string, isConnected: boolean) => {
    connectingHostId.set(hostId);
    try {
      if (isConnected) {
        await HostRuntime.disconnect(hostId);
      } else {
        await HostRuntime.connect(hostId);
      }
      await refreshDirectoryMirror();
    } catch {
      // Errors surface in Hosts settings.
    } finally {
      connectingHostId.set(null);
    }
  };

  return (
    <View
      testID="sidebar-panel"
      class="min-h-0 flex-1 bg-sidebar text-sidebar-foreground"
    >
      {/* Top 40px bar: [PanelLeft] left, [Search] + [Plus] right */}
      <WindowDragBar
        testID="sidebar-top-bar"
        safeLeft={props.safeLeft}
        minPaddingLeft={10}
        minPaddingRight={10}
        class="justify-between"
      >
        <IconButton
          testID="sidebar-toggle-btn"
          icon="panel-left"
          size="sm"
          variant="ghost"
          accessibilityLabel={t("shell.titleBar.toggleSidebar")}
          onPress={() => {
            if (props.onToggleSidebar) {
              props.onToggleSidebar();
            } else {
              void commandBus.execute(COMMAND_IDS.sidebarToggle, "button");
            }
          }}
        />
        <View class="flex-row items-center gap-0.5">
          <IconButton
            testID="sidebar-search-btn"
            icon="search"
            size="sm"
            variant="ghost"
            accessibilityLabel={t("shell.titleBar.commandCenter")}
            onPress={() =>
              void commandBus.execute(COMMAND_IDS.commandCenterOpen, "button")
            }
          />
          <IconButton
            testID="sidebar-new-workspace-btn"
            icon="plus"
            size="sm"
            variant="ghost"
            accessibilityLabel={t("shell.sidebar.itemNewWorkspace")}
            onPress={() => props.onNewWorkspace?.(null)}
          />
        </View>
      </WindowDragBar>

      {/* Workspaces section header + Display Preferences popover */}
      <View class="flex-row items-center justify-between px-3 pt-2 pb-1">
        <View class="flex-row items-center gap-1.5">
          <Text role="header" class="text-xs font-medium text-muted-foreground">
            {t("shell.sidebar.title")}
          </Text>
          {() => (directoryLoading() ? <Spinner size="sm" /> : null)}
        </View>

        <Popover
          testID="sidebar-configure-btn"
          open={displayPrefsOpen()}
          onOpenChange={({ open }) => displayPrefsOpen.set(open)}
          placement="bottom"
          align="start"
          trigger={
            <View
              accessibilityLabel={t("shell.sidebar.displayPrefs")}
              class={`size-7 items-center justify-center rounded-md hover:bg-sidebar-accent/70 ${
                displayPrefsOpen() ? "bg-sidebar-accent" : ""
              }`}
            >
              <Icon name="sliders-horizontal" size="sm" tone="muted-foreground" />
            </View>
          }
        >
          <View class="w-64 gap-3 p-1">
            <Text role="header" class="text-xs font-semibold text-foreground">
              {t("shell.sidebar.displayPrefs")}
            </Text>

            <Input
              testID="sidebar-search-input"
              size="sm"
              value={sidebarSearch()}
              placeholder={t("shell.sidebar.searchPlaceholder")}
              accessibilityLabel={t("shell.sidebar.searchPlaceholder")}
              onChange={({ value }) => setSidebarSearch(value)}
            />

            <View class="flex-row items-center justify-between gap-2">
              <Text class="text-xs text-foreground">
                {t("shell.sidebar.groupByProject")}
              </Text>
              <Switch
                testID="sidebar-pref-group-project"
                checked={groupByProject()}
                accessibilityLabel={t("shell.sidebar.groupByProject")}
                onChange={({ checked }) => groupByProject.set(checked)}
              />
            </View>

            <View class="gap-1">
              <Text class="text-xs text-muted-foreground">
                {t("shell.sidebar.itemSort")}
              </Text>
              <Select
                testID="sidebar-sort-select"
                size="sm"
                presentation="auto"
                value={sidebarSortMode()}
                accessibilityLabel={t("shell.sidebar.itemSort")}
                items={[
                  { value: "lastPrompt", title: t("shell.sidebar.sortLastPrompt") },
                  { value: "updatedAt", title: t("shell.sidebar.sortUpdated") },
                ]}
                onChange={({ value }) => {
                  if (value === "lastPrompt" || value === "updatedAt") {
                    setSidebarSortMode(value);
                  }
                }}
              />
            </View>

            {() => {
              const allHosts = hosts();
              if (allHosts.length <= 1) return null;
              return (
                <>
                  <View class="gap-1">
                    <Text class="text-xs text-muted-foreground">
                      {t("shell.sidebar.itemHostFilter")}
                    </Text>
                    <Select
                      testID="sidebar-host-filter-select"
                      size="sm"
                      presentation="auto"
                      value={hostFilter() ?? "__all__"}
                      accessibilityLabel={t("shell.sidebar.itemHostFilter")}
                      items={[
                        { value: "__all__", title: t("shell.sidebar.allHosts") },
                        ...allHosts.map((h) => ({ value: h.hostId, title: h.label })),
                      ]}
                      onChange={({ value }) => {
                        setHostFilter(!value || value === "__all__" ? null : value);
                      }}
                    />
                  </View>

                  <View class="flex-row items-center justify-between gap-2">
                    <Text class="text-xs text-foreground">
                      {t("shell.sidebar.showHostBadges")}
                    </Text>
                    <Switch
                      testID="sidebar-show-host-badges-switch"
                      checked={showHostBadges()}
                      accessibilityLabel={t("shell.sidebar.showHostBadges")}
                      onChange={({ checked }) => setShowHostBadges(checked)}
                    />
                  </View>
                </>
              );
            }}
          </View>
        </Popover>
      </View>

      {/* Virtualized Workspace List grouped by Project (STD-11) */}
      <List
        testID="sidebar-workspace-list"
        class="min-h-0 flex-1 px-2 py-1"
        fadingEdgeLength={12}
        estimatedItemSize={36}
        keyExtractor={(row) => row.key}
        each={buildSidebarFlatRows(
          filteredWorkspaces(),
          projectsMirror(),
          groupByProject(),
          collapsedGroups(),
          t("shell.sidebar.noProject"),
          Boolean(sidebarSearch().trim() || hostFilter()),
        )}
      >
        {(item) => {
          return (
            <View>
              {() => {
                const row = item();
                if (row.kind === "emptyFiltered") {
                  return (
                    <View
                      testID="sidebar-empty-filtered"
                      class="gap-2 px-2 py-4"
                    >
                      <Text class="text-xs text-muted-foreground">
                        {t("shell.sidebar.emptyWorkspaces")}
                      </Text>
                      <Button
                        testID="sidebar-clear-filters-btn"
                        variant="outline"
                        size="sm"
                        onPress={() => {
                          setSidebarSearch("");
                          setHostFilter(null);
                        }}
                      >
                        {t("explorer.clearSearch")}
                      </Button>
                    </View>
                  );
                }
                if (row.kind === "emptyWorkspaces") {
                  const showQuickStart =
                    projectsMirror().length === 0 && !sidebarSearch().trim();
                  return (
                    <View class="gap-2 px-1 py-3">
                      {showQuickStart ? (
                        <>
                          <Button
                            testID="sidebar-empty-add-project-card"
                            variant="ghost"
                            size="sm"
                            class="h-auto w-full justify-start rounded-xl border border-border/70 bg-card/60 px-3 py-2.5 text-left hover:bg-sidebar-accent/60"
                            onPress={() => {
                              displayPrefsOpen.set(false);
                              props.onAddProject?.();
                            }}
                          >
                            <View class="min-w-0 flex-1 flex-row items-start gap-2.5">
                              <View class="pt-0.5">
                                <Icon name="folder-plus" size="sm" tone="foreground" />
                              </View>
                              <View class="min-w-0 flex-1 gap-0.5">
                                <Text class="text-xs font-medium text-foreground">
                                  {t("shell.sidebar.emptyAddProjectTitle")}
                                </Text>
                                <Text class="text-xs text-muted-foreground">
                                  {t("shell.sidebar.emptyAddProjectDesc")}
                                </Text>
                              </View>
                            </View>
                          </Button>
                          <Button
                            testID="sidebar-empty-import-session-card"
                            variant="ghost"
                            size="sm"
                            class="h-auto w-full justify-start rounded-xl border border-border/70 bg-card/60 px-3 py-2.5 text-left hover:bg-sidebar-accent/60"
                            onPress={() =>
                              void commandBus.execute(
                                COMMAND_IDS.commandCenterOpen,
                                "button",
                              )
                            }
                          >
                            <View class="min-w-0 flex-1 flex-row items-start gap-2.5">
                              <View class="pt-0.5">
                                <Icon name="download" size="sm" tone="foreground" />
                              </View>
                              <View class="min-w-0 flex-1 gap-0.5">
                                <Text class="text-xs font-medium text-foreground">
                                  {t("newWorkspace.importSession")}
                                </Text>
                                <Text class="text-xs text-muted-foreground">
                                  {t("shell.sidebar.emptyImportSessionDesc")}
                                </Text>
                              </View>
                            </View>
                          </Button>
                        </>
                      ) : null}
                      <Text class="px-1.5 pt-1 text-xs text-muted-foreground">
                        {t("shell.sidebar.emptyWorkspaces")}
                      </Text>
                    </View>
                  );
                }
                if (row.kind === "groupHeader") {
                  const collapsed = Boolean(collapsedGroups()[row.groupId]);
                  return (
                    <View
                      testID={`sidebar-group-${row.groupId}`}
                      class="flex-row items-center justify-between gap-1 rounded-md px-1.5 py-1 hover:bg-sidebar-accent/40"
                    >
                      <Button
                        testID={`sidebar-group-toggle-${row.groupId}`}
                        variant="ghost"
                        size="sm"
                        class="min-h-6 flex-1 justify-start gap-1.5 px-1 py-0.5"
                        accessibilityLabel={row.title}
                        onPress={() => toggleGroupCollapsed(item().kind === "groupHeader" ? (item() as Extract<SidebarFlatRow, { kind: "groupHeader" }>).groupId : row.groupId)}
                      >
                        <View class="min-w-0 flex-1 flex-row items-center gap-1.5">
                          <Icon
                            name={row.isNoProject ? "folder-dashed" : "folder"}
                            size="sm"
                            tone="muted-foreground"
                          />
                          <Text class="min-w-0 flex-1 truncate text-xs font-medium text-muted-foreground">
                            {row.title}
                          </Text>
                        </View>
                      </Button>
                      <View class="flex-row items-center gap-0.5">
                        <IconButton
                          testID={`sidebar-group-new-${row.groupId}`}
                          icon="plus"
                          size="sm"
                          variant="ghost"
                          accessibilityLabel={`${t("shell.sidebar.itemNewWorkspace")} ${row.title}`}
                          onPress={() => {
                            const cur = item();
                            props.onNewWorkspace?.(
                              cur.kind === "groupHeader" ? cur.projectId : row.projectId,
                            );
                          }}
                        />
                        <IconButton
                          icon={collapsed ? "chevron-right" : "chevron-down"}
                          size="sm"
                          variant="ghost"
                          accessibilityLabel={row.title}
                          onPress={() => {
                            const cur = item();
                            if (cur.kind === "groupHeader") {
                              toggleGroupCollapsed(cur.groupId);
                            }
                          }}
                        />
                      </View>
                    </View>
                  );
                }
                return (
                  <View class={row.indented ? "pl-1" : ""}>
                    {renderWorkspaceRow(row.ws)}
                  </View>
                );
              }}
            </View>
          );
        }}
      </List>

      {/* Optional Plugin sidebar entries */}
      {() => {
        const pluginEntries = dedupedSidebarEntries("view");
        if (pluginEntries.length === 0) return null;
        return (
          <View
            testID="sidebar-plugin-entries"
            class="gap-0.5 border-t border-sidebar-border px-2 py-1"
          >
            {pluginEntries.map((entry) => {
              const rawTitle = entry.contribution.title;
              const label =
                typeof rawTitle === "function"
                  ? rawTitle({
                      hostIds: entry.hostIds,
                      t: (k, p) => translatePlugin(entry.pluginId, k, p),
                    })
                  : translatePlugin(entry.pluginId, rawTitle);
              return (
                <Button
                  testID={`sidebar-plugin-${entry.pluginId}-${entry.id}`}
                  variant="ghost"
                  size="sm"
                  class="w-full justify-start gap-2 px-2"
                  onPress={() =>
                    navigate({
                      kind: "plugin",
                      pluginId: entry.pluginId,
                      screenId: entry.id,
                    })
                  }
                >
                  <Icon name="blocks" size="sm" tone="muted-foreground" />
                  <Text class="text-xs text-sidebar-foreground">{label}</Text>
                </Button>
              );
            })}
          </View>
        );
      }}

      {/* Pinned Paseo Sidebar Footer: Usage row + bottom icon toolbar */}
      <View class="shrink-0 gap-1 px-2 pt-1 pb-2">
        <UsageSidebarItem />

        <View class="flex-row items-center justify-between px-0.5 pt-0.5">
          {/* Left icon group: Add Project, Hosts, Schedules, Archived */}
          <View class="flex-row items-center gap-0.5">
            <IconButton
              testID="sidebar-add-project-btn"
              icon="folder-plus"
              size="sm"
              variant="ghost"
              accessibilityLabel={t("composerDeep.addProjectButton")}
              onPress={() => props.onAddProject?.()}
            />

            <Popover
              testID="sidebar-hosts-btn"
              open={hostsPopoverOpen()}
              onOpenChange={({ open }) => hostsPopoverOpen.set(open)}
              placement="top"
              align="start"
              trigger={
                <View
                  accessibilityLabel={t("shell.sidebar.hostsLabel")}
                  class={`size-7 items-center justify-center rounded-md hover:bg-sidebar-accent/70 ${
                    hostsPopoverOpen() ? "bg-sidebar-accent" : ""
                  }`}
                >
                  <Icon name="server" size="sm" tone="muted-foreground" />
                </View>
              }
            >
              <View class="w-64 gap-2 p-1">
                <Text role="header" class="text-xs font-semibold text-foreground">
                  {t("shell.sidebar.hostsLabel")}
                </Text>
                {() => {
                  const list = hosts();
                  if (list.length === 0) {
                    return (
                      <Text class="text-xs text-muted-foreground">
                        {t("shell.sidebar.emptyHosts")}
                      </Text>
                    );
                  }
                  return (
                    <View class="gap-1">
                      {list.map((h) => {
                        const isConn = h.state === "connected";
                        return (
                          <View class="flex-row items-center justify-between gap-2 rounded-md px-2 py-1.5 hover:bg-accent/50">
                            <View class="min-w-0 flex-1 flex-row items-center gap-2">
                              <View
                                class={`size-2 shrink-0 rounded-full ${
                                  isConn
                                    ? "bg-status-dot-success"
                                    : h.state === "error"
                                      ? "bg-status-dot-danger"
                                      : "bg-muted-foreground/45"
                                }`}
                              />
                              <View class="min-w-0 flex-1">
                                <Text class="truncate text-xs font-medium text-foreground">
                                  {h.label}
                                </Text>
                                <Text class="truncate text-xs text-muted-foreground tabular-nums">
                                  {h.url}
                                </Text>
                              </View>
                            </View>
                            <Button
                              variant="ghost"
                              size="sm"
                              loading={connectingHostId() === h.hostId}
                              onPress={() => void handleToggleHostConnect(h.hostId, isConn)}
                            >
                              {isConn
                                ? t("shell.settings.disconnectAction")
                                : t("shell.settings.connectAction")}
                            </Button>
                          </View>
                        );
                      })}
                    </View>
                  );
                }}
                <Separator />
                <Button
                  testID="sidebar-hosts-manage-btn"
                  variant="ghost"
                  size="sm"
                  class="w-full justify-start"
                  onPress={() => {
                    hostsPopoverOpen.set(false);
                    navigate({ kind: "settings", section: "hosts" });
                  }}
                >
                  {t("shell.sidebar.manageHosts")}
                </Button>
              </View>
            </Popover>

            <IconButton
              testID="sidebar-schedules-btn"
              icon="calendar-clock"
              size="sm"
              variant="ghost"
              accessibilityLabel={t("schedules.navLabel")}
              onPress={() =>
                void commandBus.execute(COMMAND_IDS.navSchedules, "button")
              }
            />

            <IconButton
              testID="sidebar-archived-btn"
              icon="archive"
              size="sm"
              variant="ghost"
              accessibilityLabel={t("shell.archive.dialogTitle")}
              onPress={() => props.onOpenArchived?.()}
            />
          </View>

          {/* Right icon group: Help & Support, Settings */}
          <View class="flex-row items-center gap-0.5">
            <Menu
              testID="sidebar-help-btn"
              trigger={
                <View
                  accessibilityLabel={t("shell.sidebar.helpSupport")}
                  class="size-7 items-center justify-center rounded-md hover:bg-sidebar-accent/70"
                >
                  <Icon name="help-circle" size="sm" tone="muted-foreground" />
                </View>
              }
            >
              <MenuItem onSelect={() => reopenOnboarding()}>
                {t("shell.sidebar.reopenWelcome")}
              </MenuItem>
              <MenuItem onSelect={() => navigate({ kind: "settings", section: "about" })}>
                {t("shell.sidebar.diagnostics")}
              </MenuItem>
              <MenuSeparator />
              <MenuItem
                onSelect={() =>
                  void commandBus.execute(COMMAND_IDS.navGallery, "menu")
                }
              >
                {t("shell.sidebar.itemGallery")}
              </MenuItem>
            </Menu>

            <IconButton
              testID="sidebar-settings-btn"
              icon="settings"
              size="sm"
              variant="ghost"
              accessibilityLabel={t("shell.sidebar.itemSettings")}
              onPress={() =>
                void commandBus.execute(COMMAND_IDS.navSettings, "button")
              }
            />
          </View>
        </View>
      </View>
    </View>
  );
}

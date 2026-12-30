import { List, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { HostRuntime } from "lyrel-native";
import { COMMAND_IDS, commandBus } from "../actions";
import { isMultiWindowSupported, navigate } from "../router";
import { reopenOnboarding } from "../onboarding";
import { openImportSessionSheet } from "./AppShell";
import {
  getHostBadgeMode,
  hostFilter,
  resolveHostBadgeMode,
  resolveLabelsForWorkspace,
  setHostFilter,
  setShowHostBadges,
  setSidebarSearch,
  setSidebarSortMode,
  setSidebarTitleSource,
  setSidebarDisplayPreferences,
  setSidebarFilters,
  showHostBadges,
  sidebarSearch,
  sidebarSortMode,
  sidebarGroupMode,
  setSidebarGroupMode,
  sidebarTitleSource,
  sidebarDisplayPreferences,
  sidebarFilters,
  manualWorkspaceOrder,
  selectedWorkspaceIds,
  clearWorkspaceSelection,
  toggleWorkspaceSelection,
  uiFontFamily,
  uiFontSize,
  setShellStatusBanner,
} from "../store";
import {
  Button,
  ContextMenu,
  Dialog,
  Icon,
  IconButton,
  Input,
  LabelChip,
  Submenu,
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
import {
  openWithDefaultApplication,
  revealWithDefaultFileManager,
} from "../editor";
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
import { WorkspaceLabelManagerModal } from "./WorkspaceLabelManagerModal";
import { filterSidebarWorkspaces, projectSidebarWorkspaceDisplay, sortSidebarWorkspaces, sidebarWorkspaceTitle } from "../store/sidebar_view_store";

const META_ROWS = ["branch", "project", "host", "pullRequest", "checks", "services", "labels", "plugins"] as const;
const CHECK_PRESENTATION = {
  success: { icon: "check-circle", tone: "success", label: "shell.sidebar.checksPassed" },
  failure: { icon: "alert-circle", tone: "destructive", label: "shell.sidebar.checksFailed" },
  pending: { icon: "clock", tone: "warning", label: "shell.sidebar.checksPending" },
} as const;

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
  /** Opens the project rename and identity color sheet. */
  onEditProject?: (project: DirectoryProjectView) => void;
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
  }
  | {
    readonly kind: "pinnedMore";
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
  groupMode: "project" | "status" | "none" = grouped ? "project" : "none",
  showAllPinned = false,
): SidebarFlatRow[] {
  if (rows.length === 0 && hasActiveFilter) {
    return [{ kind: "emptyFiltered", key: "empty:filtered" }];
  }
  const allPinned = rows.filter((ws) => ws.pinned);
  const pinned = showAllPinned ? allPinned : allPinned.slice(0, 20);
  const pinnedOverflow = !showAllPinned && allPinned.length > pinned.length;
  const visibleRows = rows.filter((ws) => !ws.pinned);
  const pinnedRows: SidebarFlatRow[] = pinned.length > 0
    ? [
      { kind: "groupHeader", key: "grp:pinned", groupId: "__pinned__", title: "Pinned", isNoProject: false, projectId: null },
      ...pinned.map((ws) => ({ kind: "workspace" as const, key: `ws:${ws.hostId}:${ws.workspaceId}`, ws, indented: false })),
      ...(pinnedOverflow ? [{ kind: "pinnedMore" as const, key: "pinned:more" }] : []),
    ]
    : [];
  if (!grouped || groupMode === "none") {
    if (visibleRows.length === 0 && pinnedRows.length === 0) return [{ kind: "emptyWorkspaces", key: "empty:all" }];
    return [...pinnedRows, ...visibleRows.map((ws) => ({
      kind: "workspace" as const,
      key: `ws:${ws.hostId}:${ws.workspaceId}`,
      ws,
      indented: false,
    }))];
  }
  rows = visibleRows;

  const projectMap = new Map<string, DirectoryProjectView>();
  for (const p of projects) {
    projectMap.set(`${p.hostId}:${p.projectId}`, p);
  }
  const byProject = new Map<string, DirectoryWorkspaceView[]>();
  const noProjectRows: DirectoryWorkspaceView[] = [];
  const byStatus = new Map<string, DirectoryWorkspaceView[]>();
  for (const ws of rows) {
    const pKey = ws.projectId ? `${ws.hostId}:${ws.projectId}` : null;
    const status = ws.kind ?? "idle";
    const statusBucket = byStatus.get(status) ?? [];
    statusBucket.push(ws);
    byStatus.set(status, statusBucket);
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
  const out: SidebarFlatRow[] = [...pinnedRows];
  if (groupMode === "status") {
    for (const [status, statusRows] of byStatus) {
      const groupId = `status:${status}`;
      out.push({ kind: "groupHeader", key: `grp:${groupId}`, groupId, title: status, isNoProject: false, projectId: null });
      const visibleStatusRows = statusRows.length <= 7 ? statusRows : statusRows.filter((ws, index) => index < 7 || ws.kind !== "done");
      if (!collapsedGroups[groupId]) for (const ws of visibleStatusRows) out.push({ kind: "workspace", key: `ws:${ws.hostId}:${ws.workspaceId}`, ws, indented: true });
    }
    return out.length > 0 ? out : [{ kind: "emptyWorkspaces", key: "empty:all" }];
  }
  for (const p of projects) {
    const pKey = `${p.hostId}:${p.projectId}`;
    const pRows = byProject.get(pKey) ?? [];
    const visibleProjectRows = pRows.length <= 7
      ? pRows
      : pRows.filter((ws, index) => index < 7 || ws.kind !== "done");
    out.push({
      kind: "groupHeader",
      key: `grp:${p.hostId}:${p.projectId}`,
      groupId: pKey,
      title: p.customName ?? p.displayName,
      isNoProject: false,
      projectId: p.projectId,
    });
    if (!collapsedGroups[pKey] && !collapsedGroups[p.projectId]) {
      for (const ws of visibleProjectRows) {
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
      const visibleNoProjectRows = noProjectRows.length <= 7
        ? noProjectRows
        : noProjectRows.filter((ws, index) => index < 7 || ws.kind !== "done");
      for (const ws of visibleNoProjectRows) {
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

function SidebarRowDisplayMenu(): JSX.Element {
  const rowDisplayLabel = t("shell.sidebar.rowDisplay");
  const metaRowsLabel = t("shell.sidebar.metaRows");
  const titleLabel = t("shell.sidebar.titleSource");
  const ciLabel = t("shell.sidebar.ciStyle");
  const trailingLabel = t("shell.sidebar.trailing");
  return (
    <Menu
      testID="sidebar-row-display-menu"
      popupClass="min-w-52"
      trigger={
        <Button testID="sidebar-row-display-trigger" variant="ghost" size="sm" class="w-full justify-between" hasPopup>
          <Text>{rowDisplayLabel}</Text>
          <Icon name="chevron-right" size="sm" tone="muted-foreground" />
        </Button>
      }
    >
      <Submenu testID="sidebar-title-source" trigger={titleLabel} backLabel={rowDisplayLabel}>
        {(["title", "branch"] as const).map((value) => (
          <MenuItem
            role="menuitemradio"
            checked={sidebarTitleSource() === value}
            onSelect={() => setSidebarTitleSource(value)}
          >
            {t(`shell.sidebar.titleSources.${value}`)}
          </MenuItem>
        ))}
      </Submenu>
      <Submenu testID="sidebar-meta-rows" trigger={metaRowsLabel} backLabel={rowDisplayLabel}>
        {META_ROWS.map((item) => {
          const checked = () => {
            const prefs = sidebarDisplayPreferences();
            return prefs.metaRows[item] && (item !== "plugins" || prefs.pluginBadges) && (item !== "checks" || prefs.ciStyle !== "none");
          };
          return (
            <MenuItem
              testID={`sidebar-meta-${item}`}
              checked={checked()}
              closeOnSelect={false}
              onSelect={() => {
                const next = !checked();
                const metaRows = { [item]: next };
                if (item === "plugins") setSidebarDisplayPreferences({ metaRows, pluginBadges: next });
                else if (item === "checks" && next && sidebarDisplayPreferences().ciStyle === "none") {
                  setSidebarDisplayPreferences({ metaRows, ciStyle: "iconAndText" });
                } else setSidebarDisplayPreferences({ metaRows });
              }}
            >
              {t(`shell.sidebar.metaItems.${item}`)}
            </MenuItem>
          );
        })}
      </Submenu>
      <Submenu testID="sidebar-ci-style" trigger={ciLabel} backLabel={rowDisplayLabel}>
        {(["iconAndText", "icon", "none"] as const).map((value) => (
          <MenuItem
            role="menuitemradio"
            checked={(sidebarDisplayPreferences().metaRows.checks ? sidebarDisplayPreferences().ciStyle : "none") === value}
            onSelect={() => setSidebarDisplayPreferences({ ciStyle: value, metaRows: { checks: value !== "none" } })}
          >
            {t(`shell.sidebar.ciStyles.${value}`)}
          </MenuItem>
        ))}
      </Submenu>
      <Submenu testID="sidebar-row-trailing" trigger={trailingLabel} backLabel={rowDisplayLabel}>
        {(["diff", "timestamp"] as const).map((value) => (
          <MenuItem
            role="menuitemradio"
            checked={sidebarDisplayPreferences().trailing === value}
            onSelect={() => setSidebarDisplayPreferences({ trailing: value })}
          >
            {t(`shell.sidebar.trailingStyles.${value}`)}
          </MenuItem>
        ))}
      </Submenu>
    </Menu>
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
  const collapsedGroups = signal<Record<string, boolean>>({});
  const connectingHostId = signal<string | null>(null);
  const renamingWorkspace = signal<DirectoryWorkspaceView | null>(null);
  const renameDraft = signal("");
  const labelManagerOpen = signal(false);
  const pinnedExpanded = signal(false);

  const hosts = () => hostsMirror();
  const visibleHosts = () => {
    const filter = hostFilter();
    const all = hosts();
    if (!filter) return all;
    return all.filter((h) => h.hostId === filter);
  };
  const visibleHostCount = () => visibleHosts().length;

  const filteredWorkspaces = (): DirectoryWorkspaceView[] => {
    const filters = sidebarFilters();
    const query = sidebarSearch().trim().toLowerCase();
    const raw = filterSidebarWorkspaces(workspacesMirror(), {
      hostIds: filters.hostIds.length > 0 ? filters.hostIds : (hostFilter() ? [hostFilter()!] : []),
      projectIds: filters.projectIds,
      labels: filters.labels,
      showBackground: filters.showBackground,
    }).filter((ws) => {
      if (!query) return true;
      const hay = `${sidebarWorkspaceTitle(ws, sidebarTitleSource())} ${ws.cwd} ${ws.hostLabel} ${ws.labels.join(" ")}`.toLowerCase();
      return hay.includes(query);
    });
    return sortSidebarWorkspaces(raw, sidebarSortMode(), manualWorkspaceOrder());
  };

  const toggleGroupCollapsed = (groupId: string) => {
    collapsedGroups.update((prev) => ({
      ...prev,
      [groupId]: !prev[groupId],
    }));
  };

  const canUseNativePathActions = (hostId: string): boolean =>
    HostRuntime.listHosts().some(
      (host) => host.hostId === hostId && host.transport === "localIpc" && host.state === "connected",
    );

  const runNativePathAction = async (
    ws: DirectoryWorkspaceView,
    action: "open" | "reveal",
  ): Promise<void> => {
    if (!canUseNativePathActions(ws.hostId)) {
      setShellStatusBanner(t("workspaceHeader.externalTargetsUnavailable"));
      return;
    }
    try {
      const opened = action === "open"
        ? await openWithDefaultApplication(ws.hostId, ws.cwd)
        : await revealWithDefaultFileManager(ws.hostId, ws.cwd);
      if (!opened) setShellStatusBanner(t("workspaceHeader.externalTargetsUnavailable"));
    } catch (error) {
      setShellStatusBanner(`${t("workspaceHeader.externalTargetsUnavailable")} ${String(error)}`);
    }
  };

  const renderWorkspaceRow = (ws: DirectoryWorkspaceView): JSX.Element => {
    const rowId = `sidebar-ws-${ws.hostId}-${ws.workspaceId}`;
    const wsKey = `${ws.hostId}:${ws.workspaceId}`;
    const selected = selectedWorkspaceKey() === wsKey;
    const prefs = sidebarDisplayPreferences();
    const display = projectSidebarWorkspaceDisplay(ws, sidebarTitleSource(), prefs);
    const badgeMode = prefs.metaRows.host
      ? resolveHostBadgeMode(visibleHostCount(), showHostBadges(), getHostBadgeMode(ws.hostId)) : null;
    const projectName = prefs.metaRows.project && ws.projectId
      ? ws.projectName ?? projectsMirror().find((project) => project.hostId === ws.hostId && project.projectId === ws.projectId)?.displayName
      : undefined;
    const resolvedLabels = prefs.metaRows.labels && ws.labels.length > 0
      ? resolveLabelsForWorkspace(ws.hostId, ws.labels, mergedLabelsMirror()) : undefined;
    const pluginBadge = display.showPluginBadge ? resolveWorkspaceRowPluginBadge({
      hostId: ws.hostId,
      workspaceId: ws.workspaceId,
      cwd: ws.cwd,
      labels: ws.labels,
    }) : null;
    const check = display.checks ? CHECK_PRESENTATION[display.checks] : undefined;
    const checkLabel = check ? t(check.label) : undefined;
    const timeText = formatRelativeTime(display.timestamp);

    return (
      <ContextMenu
        trigger={
          <Button
            testID={`${rowId}-trigger`}
            variant="ghost"
            size="sm"
            selected={selected || selectedWorkspaceIds().includes(wsKey)}
            class={`min-h-8 w-full justify-start rounded-md px-2 py-1 ${selected
              ? "bg-sidebar-accent text-sidebar-accent-foreground"
              : "text-sidebar-foreground/85 hover:bg-sidebar-accent/55 hover:text-sidebar-accent-foreground"
              }`}
            accessibilityLabel={display.title}
            onPress={() => props.onOpenWorkspace(ws)}
          >
            <View testID={rowId} class="min-w-0 flex-1 flex-row items-center gap-2">
              {prefs.metaRows.services ? (
                <WorkspaceServiceSlot
                  rowId={rowId}
                  hostId={ws.hostId}
                  workspaceId={ws.workspaceId}
                  fallbackHealth={ws.serviceHealth}
                />
              ) : null}

              <View class="min-w-0 flex-1 gap-0.5">
                <View class="min-w-0 flex-row items-center gap-1.5">
                  <Text
                    style={{
                      fontSize: Math.max(11, uiFontSize() - 1),
                      ...(uiFontFamily() ? { fontFamily: uiFontFamily() } : {}),
                    }}
                    class={`min-w-0 flex-1 truncate ${selected
                      ? "font-medium text-sidebar-accent-foreground"
                      : "text-sidebar-foreground"
                      }`}
                  >
                    {display.title}
                  </Text>
                  {pluginBadge ? (
                    <Text
                      testID={`${rowId}-plugin-badge`}
                      class="shrink-0 rounded bg-sidebar-accent px-1 py-0.5 text-xs text-muted-foreground"
                    >
                      {pluginBadge.label}
                    </Text>
                  ) : null}
                </View>
                {display.branch || projectName || badgeMode || display.changeRequest || check || resolvedLabels?.length ? (
                  <View class="min-w-0 flex-row flex-wrap items-center gap-1.5 pt-0.5">
                    {display.branch ? (
                      <View class="min-w-0 max-w-full flex-row items-center gap-1">
                        <Icon name="git-branch" size="sm" tone="muted-foreground" />
                        <Text testID={`${rowId}-branch`} class="min-w-0 shrink truncate text-xs text-muted-foreground">{display.branch}</Text>
                      </View>
                    ) : null}
                    {projectName ? (
                      <View class="min-w-0 max-w-full flex-row items-center gap-1">
                        <Icon name="folder" size="sm" tone="muted-foreground" />
                        <Text testID={`${rowId}-project`} class="min-w-0 shrink truncate text-xs text-muted-foreground">{projectName}</Text>
                      </View>
                    ) : null}
                    {badgeMode === "name" ? (
                      <Text
                        testID={`${rowId}-host-badge`}
                        class="shrink-0 rounded bg-sidebar-accent px-1.5 py-0.5 text-xs font-medium text-muted-foreground"
                      >
                        {ws.hostLabel}
                      </Text>
                    ) : badgeMode === "icon" ? (
                      <View testID={`${rowId}-host-badge-icon`} accessibilityLabel={ws.hostLabel}>
                        <Icon name="laptop" size="sm" tone="muted-foreground" />
                      </View>
                    ) : null}
                    {display.changeRequest ? (
                      <View class="shrink-0 flex-row items-center gap-1">
                        <Icon name="git-fork" size="sm" tone="muted-foreground" />
                        <Text testID={`${rowId}-change-request`} class="text-xs text-muted-foreground">
                          {`#${display.changeRequest.number}`}
                        </Text>
                      </View>
                    ) : null}
                    {check ? (
                      <View testID={`${rowId}-checks`} class="shrink-0 flex-row items-center gap-1">
                        <Icon name={check.icon} size="sm" tone={check.tone} accessibilityLabel={display.showCheckText ? undefined : checkLabel} />
                        {display.showCheckText ? <Text class="text-xs text-muted-foreground">{checkLabel}</Text> : null}
                      </View>
                    ) : null}
                    {resolvedLabels?.map((lbl) => (
                      <LabelChip
                        testID={`${rowId}-label-${lbl.name}`}
                        name={lbl.name}
                        color={lbl.color}
                      />
                    ))}
                  </View>
                ) : null}
              </View>

              {display.diff ? (
                <View testID={`${rowId}-diff`} class="shrink-0 flex-row items-center gap-1">
                  <Text class="text-xs tabular-nums text-success">{`+${display.diff.additions}`}</Text>
                  <Text class="text-xs tabular-nums text-destructive">{`−${display.diff.deletions}`}</Text>
                </View>
              ) : timeText ? (
                <Text testID={`${rowId}-timestamp`} class="shrink-0 text-xs text-muted-foreground tabular-nums">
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
        <MenuItem onSelect={() => {
          renameDraft.set(ws.title ?? ws.displayName);
          renamingWorkspace.set(ws);
        }}>{t("shell.sidebar.renameWorkspace")}</MenuItem>
        <MenuItem onSelect={() => {
          void HostRuntime.getApi(ws.hostId).setWorkspacePin(ws.workspaceId, !ws.pinned).then(() => refreshDirectoryMirror());
        }}>{ws.pinned ? t("shell.sidebar.unpin") : t("shell.sidebar.pin")}</MenuItem>
        <MenuItem onSelect={() => toggleWorkspaceSelection(wsKey)}>{t("shell.sidebar.selectWorkspaces")}</MenuItem>
        <MenuItem
          disabled={!canUseNativePathActions(ws.hostId)}
          onSelect={() => void runNativePathAction(ws, "open")}
        >
          {t("workspaceHeader.openInDefaultApp")}
        </MenuItem>
        <MenuItem
          disabled={!canUseNativePathActions(ws.hostId)}
          onSelect={() => void runNativePathAction(ws, "reveal")}
        >
          {t("workspaceHeader.showInFileManager")}
        </MenuItem>
        {ws.labels.length > 0 ? (
          <Submenu trigger={t("shell.sidebar.labels")} backLabel={t("shell.sidebar.back")}>
            {ws.labels.map((label) => (
              <MenuItem checked onSelect={() => {
                void HostRuntime.getApi(ws.hostId).setWorkspaceLabelAssignment(ws.workspaceId, label, false).then(() => refreshDirectoryMirror());
              }}>{label}</MenuItem>
            ))}
          </Submenu>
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
              class={`size-7 items-center justify-center rounded-md hover:bg-sidebar-accent/70 ${displayPrefsOpen() ? "bg-sidebar-accent" : ""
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

            <View class="gap-1">
              <Text class="text-xs text-muted-foreground">{t("shell.sidebar.groupByProject")}</Text>
              <Select
                testID="sidebar-group-select"
                size="sm"
                presentation="auto"
                value={sidebarGroupMode()}
                accessibilityLabel={t("shell.sidebar.groupWorkspaces")}
                items={[
                  { value: "project", title: t("shell.sidebar.groupProject") },
                  { value: "status", title: t("shell.sidebar.groupStatus") },
                  { value: "none", title: t("shell.sidebar.groupNone") },
                ]}
                onChange={({ value }) => {
                  if (value === "project" || value === "status" || value === "none") setSidebarGroupMode(value);
                }}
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
                  { value: "manual", title: t("shell.sidebar.sortManual") },
                  { value: "created", title: t("shell.sidebar.sortCreated") },
                  { value: "lastPrompt", title: t("shell.sidebar.sortLastPrompt") },
                  { value: "status", title: t("shell.sidebar.sortStatus") },
                  { value: "statusChange", title: t("shell.sidebar.sortStatusChange") },
                ]}
                onChange={({ value }) => {
                  if (value === "manual" || value === "created" || value === "lastPrompt" || value === "status" || value === "statusChange") {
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
            <SidebarRowDisplayMenu />
            <Button
              testID="sidebar-manage-labels-btn"
              variant="ghost"
              size="sm"
              class="w-full justify-start"
              onPress={() => { displayPrefsOpen.set(false); labelManagerOpen.set(true); }}
            >
              {t("shell.sidebar.manageLabels")}
            </Button>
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
          sidebarGroupMode() !== "none",
          collapsedGroups(),
          t("shell.sidebar.noProject"),
          Boolean(sidebarSearch().trim() || hostFilter() || sidebarFilters().hostIds.length || sidebarFilters().projectIds.length || sidebarFilters().labels.length),
          sidebarGroupMode(),
          pinnedExpanded(),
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
                          setSidebarFilters({ projectIds: [], labels: [] });
                        }}
                      >
                        {t("explorer.clearSearch")}
                      </Button>
                    </View>
                  );
                }
                if (row.kind === "pinnedMore") {
                  return (
                    <Button
                      testID="sidebar-pinned-show-more"
                      variant="ghost"
                      size="sm"
                      class="w-full justify-start px-2 text-xs text-muted-foreground"
                      onPress={() => pinnedExpanded.set(true)}
                    >
                      {t("shell.sidebar.showMore")}
                    </Button>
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
                            onPress={() => openImportSessionSheet()}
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
                        {() => {
                          if (row.isNoProject || !row.projectId) return null;
                          const project = projectsMirror().find(
                            (entry) =>
                              entry.projectId === row.projectId &&
                              `${entry.hostId}:${entry.projectId}` === row.groupId,
                          );
                          if (!project) return null;
                          return (
                            <IconButton
                              testID={`sidebar-group-edit-${row.groupId}`}
                              icon="pencil"
                              size="sm"
                              variant="ghost"
                              accessibilityLabel={t("shell.sidebar.editProject")}
                              onPress={() => props.onEditProject?.(project)}
                            />
                          );
                        }}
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

      {() => {
        const selected = selectedWorkspaceIds();
        if (selected.length === 0) return null;
        return (
          <View testID="workspace-selection-toast" class="mx-2 mb-1 flex-row items-center gap-2 rounded-lg border border-border bg-card px-3 py-2">
            <Text class="min-w-0 flex-1 text-xs text-foreground">{t("shell.sidebar.selectedCount", { count: selected.length })}</Text>
            <Button
              testID="workspace-selection-archive"
              variant="destructive"
              size="sm"
              onPress={() => {
                if (props.onArchiveWorkspace) {
                  // The shell callback owns the existing archive confirmation flow; Sidebar never calls HostApi directly here.
                  for (const workspace of workspacesMirror()) if (selected.includes(`${workspace.hostId}:${workspace.workspaceId}`)) props.onArchiveWorkspace(workspace);
                }
                clearWorkspaceSelection();
              }}
            >{t("shell.sidebar.archiveSelected")}</Button>
            <IconButton icon="x" size="sm" variant="ghost" accessibilityLabel={t("shell.sidebar.clearSelection")} onPress={() => clearWorkspaceSelection()} />
          </View>
        );
      }}

      {/* Pinned Paseo Sidebar Footer: Usage row + bottom icon toolbar */}
      <View class="shrink-0 gap-1 px-2 pt-1 pb-2">
        <UsageSidebarItem />
        {() => {
          const pluginEntries = dedupedSidebarEntries("footer");
          if (pluginEntries.length === 0) return null;
          return (
            <View
              testID="sidebar-plugin-footer-items"
              class="gap-0.5 border-t border-sidebar-border px-1 pt-1"
            >
              {pluginEntries.map((entry) => (
                <View testID={`sidebar-plugin-footer-${entry.pluginId}-${entry.id}`}>
                  {entry.contribution.render({
                    pluginId: entry.pluginId,
                    hostIds: entry.hostIds,
                    activeHostId: entry.hostIds[0] ?? null,
                    t: (key, params) => translatePlugin(entry.pluginId, key, params),
                  })}
                </View>
              ))}
            </View>
          );
        }}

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
                  class={`size-7 items-center justify-center rounded-md hover:bg-sidebar-accent/70 ${hostsPopoverOpen() ? "bg-sidebar-accent" : ""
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
                                class={`size-2 shrink-0 rounded-full ${isConn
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

      <Dialog
        testID="sidebar-rename-dialog"
        open={renamingWorkspace() !== null}
        accessibilityLabel={t("shell.sidebar.renameWorkspace")}
        closeOnEscape
        class="m-auto w-full max-w-md rounded-xl border border-border bg-background p-4 shadow-lg"
        onOpenChange={({ open }) => { if (!open) renamingWorkspace.set(null); }}
      >
        <View class="gap-3">
          <Text role="header" class="text-base font-semibold text-foreground">{t("shell.sidebar.renameWorkspace")}</Text>
          <Input
            testID="sidebar-rename-input"
            value={renameDraft()}
            accessibilityLabel={t("shell.sidebar.workspaceName")}
            onChange={({ value }) => renameDraft.set(value)}
          />
          <View class="flex-row justify-end gap-2">
            <Button variant="ghost" size="sm" onPress={() => renamingWorkspace.set(null)}>{t("shell.sidebar.cancel")}</Button>
            <Button variant="primary" size="sm" onPress={() => {
              const ws = renamingWorkspace();
              const title = renameDraft().trim();
              if (!ws || !title) return;
              void HostRuntime.getApi(ws.hostId).setWorkspaceTitle(ws.workspaceId, title).then(() => {
                renamingWorkspace.set(null);
                void refreshDirectoryMirror();
              });
            }}>{t("shell.sidebar.save")}</Button>
          </View>
        </View>
      </Dialog>
      <WorkspaceLabelManagerModal open={labelManagerOpen()} onClose={() => labelManagerOpen.set(false)} />
    </View>
  );
}

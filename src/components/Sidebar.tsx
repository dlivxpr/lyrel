import {
  Clipboard,
  colorScheme,
  computed,
  List,
  signal,
  Text,
  untracked,
  View,
  windowSize,
  type JSX,
} from "nsh";
import { isAvailable as desktopAvailable } from "nsh/desktop";
import { t } from "nsh/i18n";
import { HostRuntime } from "lyrel-native";
import { COMMAND_IDS, commandBus } from "../actions";
import { isMultiWindowSupported, navigate } from "../router";
import { reopenOnboarding } from "../onboarding";
import { openImportSessionSheet } from "./AppShell";
import {
  clearWorkspaceSelection,
  getHostBadgeMode,
  hostFilter,
  manualWorkspaceOrder,
  resolveHostBadgeMode,
  resolveLabelsForWorkspace,
  selectedWorkspaceIds,
  setHostFilter,
  setManualWorkspaceOrder,
  setShellStatusBanner,
  setShowHostBadges,
  setSidebarDisplayPreferences,
  setSidebarFilters,
  setSidebarGroupMode,
  setSidebarSearch,
  setSidebarSortMode,
  setSidebarTitleSource,
  showHostBadges,
  sidebarDisplayPreferences,
  sidebarFilters,
  sidebarGroupMode,
  sidebarSearch,
  sidebarSortMode,
  sidebarTitleSource,
  sidebarWidth,
  toggleWorkspaceSelection,
  uiFontFamily,
  uiFontSize,
} from "../store";
import {
  AlertDialog,
  Button,
  ContextMenu,
  deriveIdentityColorId,
  Dialog,
  Icon,
  IconButton,
  identityForeground,
  identityTint,
  Input,
  LabelChip,
  Menu,
  MenuItem,
  MenuSeparator,
  Popover,
  Select,
  Separator,
  Spinner,
  StatusRing,
  Submenu,
  Switch,
  Tooltip,
  WindowDragBar,
  type IconName,
} from "../ui";
import { UsageSidebarItem } from "../usage";
import {
  openWithDefaultApplication,
  revealWithDefaultFileManager,
} from "../editor";
import { workspaceServiceHealthSummary } from "../automation/scripts";
import {
  activeHostForPlugin,
  dedupedSidebarEntries,
  getActivePluginSidebarView,
  resolveWorkspaceRowPluginBadge,
  selectDefaultSidebarView,
  selectPluginSidebarView,
  translatePlugin,
} from "../plugins";
import {
  clearWorkspaceAttention,
  directoryLoading,
  hostsMirror,
  markWorkspaceUnread,
  mergedLabelsMirror,
  projectsMirror,
  refreshDirectoryMirror,
  selectedWorkspaceKey,
  workspaceAttentionSignal,
  workspacesMirror,
  type DirectoryProjectView,
  type DirectoryWorkspaceView,
} from "./directory_state";
import { projectInitials } from "./ProjectEditSheet";
import { WorkspaceHoverCard } from "./WorkspaceHoverCard";
import { WorkspaceLabelManagerModal } from "./WorkspaceLabelManagerModal";
import { WorktreeSetupCallout } from "./WorktreeSetupCallout";
import {
  filterSidebarWorkspaces,
  projectSidebarWorkspaceDisplay,
  resolveSidebarWorkspaceLeadingState,
  sidebarWorkspaceTitle,
  sortSidebarWorkspaces,
} from "../store/sidebar_view_store";

const META_ROWS = [
  { id: "branch", icon: "git-branch" },
  { id: "project", icon: "folder" },
  { id: "host", icon: "server" },
  { id: "pullRequest", icon: "git-pull-request" },
  { id: "checks", icon: "circle-check" },
  { id: "services", icon: "globe" },
  { id: "labels", icon: "tag" },
  { id: "plugins", icon: "blocks" },
] as const;

const CHECK_PRESENTATION = {
  success: { icon: "check-circle", tone: "success", label: "shell.sidebar.checksPassed" },
  failure: { icon: "alert-circle", tone: "destructive", label: "shell.sidebar.checksFailed" },
  pending: { icon: "clock", tone: "warning", label: "shell.sidebar.checksPending" },
} as const;

const STATUS_GROUP_ICON: Record<string, { icon: IconName; tone: "destructive" | "warning" | "success" | "info" | "muted-foreground" }> = {
  needs_input: { icon: "circle-alert", tone: "warning" },
  failed: { icon: "circle-x", tone: "destructive" },
  error: { icon: "circle-x", tone: "destructive" },
  attention: { icon: "circle-check", tone: "success" },
  running: { icon: "circle-dot", tone: "info" },
  waiting: { icon: "clock", tone: "warning" },
  done: { icon: "circle-check", tone: "muted-foreground" },
  idle: { icon: "circle-dashed", tone: "muted-foreground" },
};

const MAX_PINNED_VISIBLE = 20;
const MAX_GROUP_VISIBLE = 7;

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
  /** Active workspace getter for contextual sidebar callouts. */
  activeWorkspace?: () => DirectoryWorkspaceView | null;
}

const NO_PROJECT_GROUP_ID = "__no_project__";
const PINNED_GROUP_ID = "__pinned__";

/** Discriminated row item fed to the virtualized Sidebar `<List>` (STD-11). */
export type SidebarFlatRow =
  | {
      readonly kind: "groupHeader";
      readonly key: string;
      readonly groupId: string;
      readonly title: string;
      readonly isNoProject: boolean;
      readonly projectId: string | null;
      readonly statusBucket?: string;
    }
  | {
      readonly kind: "workspace";
      readonly key: string;
      readonly ws: DirectoryWorkspaceView;
      readonly indented: boolean;
      readonly outsideProjectGroup?: boolean;
    }
  | {
      readonly kind: "groupMore";
      readonly key: string;
      readonly groupId: string;
      readonly hiddenCount: number;
      readonly expanded: boolean;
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
    }
  | {
      readonly kind: "projectNewWorkspace";
      readonly key: string;
      readonly groupId: string;
      readonly projectId: string;
      readonly title: string;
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
  expandedGroups: Readonly<Record<string, boolean>> = {},
  workspacesSectionCollapsed = false,
): SidebarFlatRow[] {
  if (rows.length === 0 && hasActiveFilter) {
    return [{ kind: "emptyFiltered", key: "empty:filtered" }];
  }
  const allPinned = rows.filter((ws) => ws.pinned);
  const pinned = showAllPinned ? allPinned : allPinned.slice(0, MAX_PINNED_VISIBLE);
  const pinnedOverflow = !showAllPinned && allPinned.length > pinned.length;
  const visibleRows = rows.filter((ws) => !ws.pinned);
  const pinnedCollapsed = Boolean(collapsedGroups[PINNED_GROUP_ID]);
  const pinnedRows: SidebarFlatRow[] =
    allPinned.length > 0
      ? [
          {
            kind: "groupHeader",
            key: "grp:pinned",
            groupId: PINNED_GROUP_ID,
            title: "Pinned",
            isNoProject: false,
            projectId: null,
          },
          ...(pinnedCollapsed
            ? []
            : [
                ...pinned.map((ws) => ({
                  kind: "workspace" as const,
                  key: `ws:${ws.hostId}:${ws.workspaceId}`,
                  ws,
                  indented: false,
                  outsideProjectGroup: true,
                })),
                ...(pinnedOverflow
                  ? [{ kind: "pinnedMore" as const, key: "pinned:more" }]
                  : []),
              ]),
        ]
      : [];

  if (workspacesSectionCollapsed) {
    return pinnedRows;
  }

  if (!grouped || groupMode === "none") {
    if (visibleRows.length === 0 && pinnedRows.length === 0) {
      return [{ kind: "emptyWorkspaces", key: "empty:all" }];
    }
    return [
      ...pinnedRows,
      ...visibleRows.map((ws) => ({
        kind: "workspace" as const,
        key: `ws:${ws.hostId}:${ws.workspaceId}`,
        ws,
        indented: false,
        outsideProjectGroup: true,
      })),
    ];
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
    const status = ws.status ?? ws.kind ?? "idle";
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
    return pinnedRows.length > 0 ? pinnedRows : [{ kind: "emptyWorkspaces", key: "empty:all" }];
  }

  const out: SidebarFlatRow[] = [...pinnedRows];
  const appendGroupRows = (
    groupId: string,
    groupRows: DirectoryWorkspaceView[],
    outsideProjectGroup: boolean,
  ) => {
    const expanded = Boolean(expandedGroups[groupId]);
    const capped =
      expanded || groupRows.length <= MAX_GROUP_VISIBLE
        ? groupRows
        : groupRows.filter((ws, index) => index < MAX_GROUP_VISIBLE || ws.kind !== "done");
    for (const ws of capped) {
      out.push({
        kind: "workspace",
        key: `ws:${ws.hostId}:${ws.workspaceId}`,
        ws,
        indented: true,
        outsideProjectGroup,
      });
    }
    const hiddenCount = groupRows.length - capped.length;
    if (hiddenCount > 0 || expanded) {
      out.push({
        kind: "groupMore",
        key: `more:${groupId}`,
        groupId,
        hiddenCount,
        expanded,
      });
    }
  };

  if (groupMode === "status") {
    for (const [status, statusRows] of byStatus) {
      const groupId = `status:${status}`;
      out.push({
        kind: "groupHeader",
        key: `grp:${groupId}`,
        groupId,
        title: status,
        isNoProject: false,
        projectId: null,
        statusBucket: status,
      });
      if (!collapsedGroups[groupId]) {
        appendGroupRows(groupId, statusRows, true);
      }
    }
    return out.length > 0 ? out : [{ kind: "emptyWorkspaces", key: "empty:all" }];
  }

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
      if (pRows.length === 0 && !hasActiveFilter) {
        out.push({
          kind: "projectNewWorkspace",
          key: `new:${pKey}`,
          groupId: pKey,
          projectId: p.projectId,
          title: p.customName ?? p.displayName,
        });
      } else {
        appendGroupRows(pKey, pRows, false);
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
      appendGroupRows(NO_PROJECT_GROUP_ID, noProjectRows, true);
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

function ProjectInitialTile(props: {
  readonly hostId: string;
  readonly projectId: string;
  readonly name: string;
  readonly testID?: string;
}): JSX.Element {
  const colorId = () => deriveIdentityColorId(`${props.hostId}:${props.projectId}`);
  const letter = () => projectInitials(props.name).slice(0, 1);

  return (
    <View
      testID={props.testID}
      class="size-4 shrink-0 items-center justify-center rounded"
      style={{ backgroundColor: identityTint(colorId(), colorScheme()) }}
    >
      <Text
        class="text-[10px] font-semibold"
        style={{ color: identityForeground(colorId(), colorScheme()) }}
      >
        {letter()}
      </Text>
    </View>
  );
}

/** Single-slot leading indicator rendered on each Sidebar **Workspace** row. */
export function WorkspaceServiceSlot(props: {
  rowId: string;
  hostId: string;
  workspaceId: string;
  fallbackHealth: DirectoryWorkspaceView["serviceHealth"];
  workspace?: DirectoryWorkspaceView;
}): JSX.Element {
  const attention = workspaceAttentionSignal(props.hostId, props.workspaceId);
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
        const att = attention();
        const leadingState = props.workspace
          ? resolveSidebarWorkspaceLeadingState(props.workspace, att)
          : att.attentionReason === "permission_request"
            ? "needs_input"
            : att.attentionReason === "error"
              ? "failed"
              : att.unread || att.attentionReason === "finished"
                ? "unread"
                : "idle";

        const ariaLabel =
          effective === "unhealthy"
            ? t("scripts.sidebar.unhealthyAlert")
            : leadingState === "needs_input"
              ? t("sidebar.statusBucket.needsInput")
              : leadingState === "failed"
                ? t("sidebar.statusBucket.failed")
                : leadingState === "running"
                  ? t("sidebar.statusBucket.working")
                  : leadingState === "waiting"
                    ? t("sidebar.statusBucket.waiting")
                    : leadingState === "unread"
                      ? t("notifications.markUnread")
                      : effective === "pending"
                        ? t("scripts.sidebar.pendingStatus")
                        : effective === "healthy"
                          ? t("shell.sidebar.serviceHealthy")
                          : t("shell.sidebar.serviceIdle");

        return (
          <View
            testID={`${props.rowId}-service-slot`}
            accessibilityLabel={ariaLabel}
            class="size-4 shrink-0 items-center justify-center"
          >
            {effective === "unhealthy" ? (
              <Icon
                testID={`${props.rowId}-service-alert`}
                name="alert-triangle"
                size="sm"
                tone="destructive"
                accessibilityLabel={ariaLabel}
              />
            ) : leadingState === "needs_input" ? (
              <Icon
                testID={`${props.rowId}-status-needs-input`}
                name="circle-alert"
                size="sm"
                tone="warning"
                accessibilityLabel={ariaLabel}
              />
            ) : leadingState === "failed" ? (
              <Icon
                testID={`${props.rowId}-status-failed`}
                name="circle-x"
                size="sm"
                tone="destructive"
                accessibilityLabel={ariaLabel}
              />
            ) : leadingState === "running" ? (
              <View
                testID={`${props.rowId}-status-running`}
                accessibilityLabel={ariaLabel}
                class="items-center justify-center"
              >
                <StatusRing size="sm" />
              </View>
            ) : leadingState === "waiting" ? (
              <Icon
                testID={`${props.rowId}-status-waiting`}
                name="clock"
                size="sm"
                tone="warning"
                accessibilityLabel={ariaLabel}
              />
            ) : leadingState === "unread" ? (
              <View
                testID={`${props.rowId}-status-unread`}
                accessibilityLabel={ariaLabel}
                class="size-2 rounded-full bg-primary"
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
        <View
          testID="sidebar-row-display-trigger"
          role="button"
          accessibilityLabel={rowDisplayLabel}
          class="min-h-[30px] w-full flex-row items-center justify-between rounded-md px-2 py-1 hover:bg-accent/60"
        >
          <Text class="text-xs text-foreground">{t("sidebar.display.show.label")}</Text>
          <Icon name="chevron-right" size="sm" tone="muted-foreground" />
        </View>
      }
    >
      <Submenu testID="sidebar-title-source" trigger={titleLabel} backLabel={rowDisplayLabel}>
        {(
          [
            { value: "title", icon: "type" },
            { value: "branch", icon: "git-branch" },
          ] as const
        ).map(({ value, icon }) => (
          <MenuItem
            role="menuitemradio"
            icon={icon}
            checked={sidebarTitleSource() === value}
            onSelect={() => setSidebarTitleSource(value)}
          >
            {t(`shell.sidebar.titleSources.${value}`)}
          </MenuItem>
        ))}
      </Submenu>
      <Submenu testID="sidebar-meta-rows" trigger={metaRowsLabel} backLabel={rowDisplayLabel}>
        {META_ROWS.map(({ id: item, icon }) => {
          const checked = () => {
            const prefs = sidebarDisplayPreferences();
            return (
              prefs.metaRows[item] &&
              (item !== "plugins" || prefs.pluginBadges) &&
              (item !== "checks" || prefs.ciStyle !== "none")
            );
          };
          return (
            <MenuItem
              testID={`sidebar-meta-${item}`}
              icon={icon}
              checked={checked()}
              closeOnSelect={false}
              onSelect={() => {
                const next = !checked();
                const metaRows = { [item]: next };
                if (item === "plugins") {
                  setSidebarDisplayPreferences({ metaRows, pluginBadges: next });
                } else if (
                  item === "checks" &&
                  next &&
                  sidebarDisplayPreferences().ciStyle === "none"
                ) {
                  setSidebarDisplayPreferences({ metaRows, ciStyle: "iconAndText" });
                } else {
                  setSidebarDisplayPreferences({ metaRows });
                }
              }}
            >
              {t(`shell.sidebar.metaItems.${item}`)}
            </MenuItem>
          );
        })}
      </Submenu>
      <Submenu testID="sidebar-ci-style" trigger={ciLabel} backLabel={rowDisplayLabel}>
        {(
          [
            { value: "iconAndText", icon: "captions" },
            { value: "icon", icon: "circle-check" },
            { value: "none", icon: "eye-off" },
          ] as const
        ).map(({ value, icon }) => (
          <MenuItem
            role="menuitemradio"
            icon={icon}
            checked={
              (sidebarDisplayPreferences().metaRows.checks
                ? sidebarDisplayPreferences().ciStyle
                : "none") === value
            }
            onSelect={() =>
              setSidebarDisplayPreferences({ ciStyle: value, metaRows: { checks: value !== "none" } })
            }
          >
            {t(`shell.sidebar.ciStyles.${value}`)}
          </MenuItem>
        ))}
      </Submenu>
      <Submenu testID="sidebar-row-trailing" trigger={trailingLabel} backLabel={rowDisplayLabel}>
        {(
          [
            { value: "diff", icon: "diff" },
            { value: "timestamp", icon: "clock" },
          ] as const
        ).map(({ value, icon }) => (
          <MenuItem
            role="menuitemradio"
            icon={icon}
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
 * - Top 36pt draggable bar: `[PanelLeft]` left (clearing macOS traffic lights), `[Search]` + `[Plus]` right
 * - Collapsible `Pinned` & `Workspaces` sections + `Display preferences` (`settings-2`) popover
 * - Project groups with colored initial tiles, hover edit/`+`, overflow `Show more`, and ContextMenu
 * - Workspace rows with `WorkspaceHoverCard`, inline rename (`>= 992pt`), multi-select, manual drag reorder, and hover quick Archive / `⋯`
 * - `WorktreeSetupCallout` + `UsageSidebarItem` + pinned footer icon strip
 */
export function Sidebar(props: SidebarProps): JSX.Element {
  const displayPrefsOpen = signal(false);
  const hostsPopoverOpen = signal(false);
  const hostSearchQuery = signal("");
  const collapsedGroups = signal<Record<string, boolean>>({});
  const expandedGroups = signal<Record<string, boolean>>({});
  const workspacesSectionCollapsed = signal(false);
  const sectionHovered = signal(false);
  const hoveredGroupId = signal<string | null>(null);
  const connectingHostId = signal<string | null>(null);
  const renamingWorkspace = signal<DirectoryWorkspaceView | null>(null);
  const inlineRenameKey = signal<string | null>(null);
  const renameDraft = signal("");
  const hoveredRowKey = signal<string | null>(null);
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

  const hasActiveFilter = () =>
    Boolean(
      sidebarSearch().trim() ||
        hostFilter() ||
        sidebarFilters().hostIds.length ||
        sidebarFilters().projectIds.length ||
        sidebarFilters().labels.length,
    );

  const filteredWorkspaces = (): DirectoryWorkspaceView[] => {
    const filters = sidebarFilters();
    const query = sidebarSearch().trim().toLowerCase();
    const raw = filterSidebarWorkspaces(workspacesMirror(), {
      hostIds: filters.hostIds.length > 0 ? filters.hostIds : hostFilter() ? [hostFilter()!] : [],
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

  const toggleGroupExpanded = (groupId: string) => {
    expandedGroups.update((prev) => ({
      ...prev,
      [groupId]: !prev[groupId],
    }));
  };

  const canUseNativePathActions = (hostId: string): boolean =>
    HostRuntime.listHosts().some(
      (host) =>
        host.hostId === hostId && host.transport === "localIpc" && host.state === "connected",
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
      const opened =
        action === "open"
          ? await openWithDefaultApplication(ws.hostId, ws.cwd)
          : await revealWithDefaultFileManager(ws.hostId, ws.cwd);
      if (!opened) setShellStatusBanner(t("workspaceHeader.externalTargetsUnavailable"));
    } catch (error) {
      setShellStatusBanner(`${t("workspaceHeader.externalTargetsUnavailable")} ${String(error)}`);
    }
  };

  const beginRename = (ws: DirectoryWorkspaceView) => {
    const wsKey = `${ws.hostId}:${ws.workspaceId}`;
    renameDraft.set(ws.title ?? ws.displayName);
    if (windowSize().width >= 992) {
      inlineRenameKey.set(wsKey);
    } else {
      renamingWorkspace.set(ws);
    }
  };

  const commitInlineRename = (ws: DirectoryWorkspaceView) => {
    const title = renameDraft().trim();
    inlineRenameKey.set(null);
    if (!title || title === (ws.title ?? ws.displayName)) return;
    void HostRuntime.getApi(ws.hostId)
      .setWorkspaceTitle(ws.workspaceId, title)
      .then(() => refreshDirectoryMirror())
      .catch((err) => setShellStatusBanner(String(err)));
  };

  const handleRemoveProject = async (project: DirectoryProjectView) => {
    const name = project.customName ?? project.displayName;
    const confirmed = await AlertDialog.show({
      title: t("sidebar.project.confirmations.removeTitle"),
      description: t("sidebar.project.confirmations.removeMessage", { projectName: name }),
      actions: [
        { id: "cancel", label: t("sidebar.project.confirmations.cancel"), role: "cancel" },
        { id: "remove", label: t("sidebar.project.confirmations.removeConfirm"), role: "destructive" },
      ],
    });
    if (confirmed.action !== "remove") return;
    let api;
    try {
      api = HostRuntime.getApi(project.hostId);
      await api.removeProject(project.projectId);
      await refreshDirectoryMirror();
    } catch (err) {
      setShellStatusBanner(String(err));
    } finally {
      api?.dispose();
    }
  };

  const renderWorkspaceMenuItems = (ws: DirectoryWorkspaceView, wsKey: string): JSX.Element => {
    const rowId = `sidebar-ws-${ws.hostId}-${ws.workspaceId}`;
    const hostLabels = mergedLabelsMirror().filter((l) => l.hostId === ws.hostId);
    return (
      <>
        <MenuItem icon="arrow-up-right" onSelect={() => props.onOpenWorkspace(ws)}>
          {t("shell.sidebar.openWorkspace")}
        </MenuItem>
        {isMultiWindowSupported() && props.onOpenWorkspaceInNewWindow ? (
          <MenuItem icon="external-link" onSelect={() => props.onOpenWorkspaceInNewWindow?.(ws)}>
            {t("shell.workspaceView.openNewWindow")}
          </MenuItem>
        ) : null}
        {props.onCopyWorkspaceLink ? (
          <MenuItem icon="link" onSelect={() => props.onCopyWorkspaceLink?.(ws)}>
            {t("shell.workspaceView.copyDeepLink")}
          </MenuItem>
        ) : null}
        <MenuItem
          icon="copy"
          onSelect={() => {
            void Clipboard.writeText(ws.cwd).catch(() => {});
            setShellStatusBanner(t("sidebar.workspace.toasts.pathCopied"));
          }}
        >
          {t("sidebar.workspace.actions.copyPath")}
        </MenuItem>
        {ws.branch ? (
          <MenuItem
            icon="git-branch"
            onSelect={() => {
              if (!ws.branch) return;
              void Clipboard.writeText(ws.branch).catch(() => {});
              setShellStatusBanner(t("sidebar.workspace.toasts.branchNameCopied"));
            }}
          >
            {t("sidebar.workspace.actions.copyBranchName")}
          </MenuItem>
        ) : null}
        <MenuSeparator />
        <MenuItem icon="pencil" onSelect={() => beginRename(ws)}>
          {t("shell.sidebar.renameWorkspace")}
        </MenuItem>
        <MenuItem
          icon={ws.pinned ? "pin-off" : "pin"}
          onSelect={() => {
            void HostRuntime.getApi(ws.hostId)
              .setWorkspacePin(ws.workspaceId, !ws.pinned)
              .then(() => refreshDirectoryMirror());
          }}
        >
          {ws.pinned ? t("shell.sidebar.unpin") : t("shell.sidebar.pin")}
        </MenuItem>
        <MenuItem
          testID={`${rowId}-mark-unread`}
          icon="circle-dot"
          onSelect={() => {
            void markWorkspaceUnread(ws.hostId, ws.workspaceId).catch((err) =>
              setShellStatusBanner(String(err)),
            );
          }}
        >
          {t("notifications.markUnread")}
        </MenuItem>
        <MenuItem icon="square-check-big" onSelect={() => toggleWorkspaceSelection(wsKey)}>
          {t("shell.sidebar.selectWorkspaces")}
        </MenuItem>
        <MenuItem
          icon="app-window"
          disabled={!canUseNativePathActions(ws.hostId)}
          onSelect={() => void runNativePathAction(ws, "open")}
        >
          {t("workspaceHeader.openInDefaultApp")}
        </MenuItem>
        <MenuItem
          icon="folder-open"
          disabled={!canUseNativePathActions(ws.hostId)}
          onSelect={() => void runNativePathAction(ws, "reveal")}
        >
          {t("workspaceHeader.showInFileManager")}
        </MenuItem>
        {hostLabels.length > 0 ? (
          <Submenu trigger={t("shell.sidebar.labels")} backLabel={t("shell.sidebar.back")}>
            {hostLabels.map((lbl) => {
              const assigned = ws.labels.some(
                (name) => name.toLowerCase() === lbl.name.toLowerCase(),
              );
              return (
                <MenuItem
                  checked={assigned}
                  closeOnSelect={false}
                  onSelect={() => {
                    void HostRuntime.getApi(ws.hostId)
                      .setWorkspaceLabelAssignment(ws.workspaceId, lbl.name, !assigned)
                      .then(() => refreshDirectoryMirror());
                  }}
                >
                  {lbl.name}
                </MenuItem>
              );
            })}
          </Submenu>
        ) : null}
        {props.onArchiveWorkspace ? (
          <>
            <MenuSeparator />
            <MenuItem
              icon="archive"
              destructive
              onSelect={() => props.onArchiveWorkspace?.(ws)}
            >
              {t("shell.sidebar.contextArchive")}
            </MenuItem>
          </>
        ) : null}
      </>
    );
  };

  const renderWorkspaceRow = (
    getRow: () => Extract<SidebarFlatRow, { kind: "workspace" }>,
  ): JSX.Element => {
    const initialRow = untracked(() => getRow());
    const initialWs = initialRow.ws;
    const rowId = `sidebar-ws-${initialWs.hostId}-${initialWs.workspaceId}`;
    const wsKey = `${initialWs.hostId}:${initialWs.workspaceId}`;
    const currentWs = () => getRow().ws;
    const isOutsideProjectGroup = () => Boolean(getRow().outsideProjectGroup);
    const isSelected = () => selectedWorkspaceKey() === wsKey;
    const isSelectionMode = () => selectedWorkspaceIds().length > 0;
    const isBulkSelected = () => selectedWorkspaceIds().includes(wsKey);
    const isRenaming = () => inlineRenameKey() === wsKey;
    const isHovered = () => hoveredRowKey() === wsKey && !isRenaming();
    const showHoverActions = () =>
      isHovered() && !isSelectionMode() && Boolean(props.onArchiveWorkspace);

    const rowPresentation = computed(() => {
      const ws = currentWs();
      const prefs = sidebarDisplayPreferences();
      const display = projectSidebarWorkspaceDisplay(ws, sidebarTitleSource(), prefs);
      const badgeMode = prefs.metaRows.host
        ? resolveHostBadgeMode(visibleHostCount(), showHostBadges(), getHostBadgeMode(ws.hostId))
        : null;
      const projectObj = ws.projectId
        ? projectsMirror().find(
            (project) => project.hostId === ws.hostId && project.projectId === ws.projectId,
          )
        : undefined;
      const projectName =
        prefs.metaRows.project && ws.projectId
          ? ws.projectName ?? projectObj?.customName ?? projectObj?.displayName
          : undefined;
      const resolvedLabels =
        prefs.metaRows.labels && ws.labels.length > 0
          ? resolveLabelsForWorkspace(ws.hostId, ws.labels, mergedLabelsMirror())
          : undefined;
      const pluginBadge = display.showPluginBadge
        ? resolveWorkspaceRowPluginBadge({
            hostId: ws.hostId,
            workspaceId: ws.workspaceId,
            cwd: ws.cwd,
            labels: ws.labels,
          })
        : null;
      const check = display.checks ? CHECK_PRESENTATION[display.checks] : undefined;
      const checkLabel = check ? t(check.label) : undefined;
      const timeText = formatRelativeTime(display.timestamp);
      return {
        ws,
        prefs,
        display,
        badgeMode,
        projectObj,
        projectName,
        resolvedLabels,
        pluginBadge,
        check,
        checkLabel,
        timeText,
      };
    });

    const canDragManual = () =>
      sidebarSortMode() === "manual" &&
      !hasActiveFilter() &&
      !isSelectionMode() &&
      !isRenaming();

    const rowButton = (
      <View
        class="relative"
        dragValue={canDragManual() ? initialWs.workspaceId : undefined}
        canDrop={(val) =>
          canDragManual() && typeof val === "string" && val !== initialWs.workspaceId
        }
        onDrop={({ value, y, height }) => {
          if (!canDragManual() || typeof value !== "string") return;
          const currentOrder = filteredWorkspaces().map((item) => item.workspaceId);
          const from = currentOrder.indexOf(value);
          const toRaw = currentOrder.indexOf(initialWs.workspaceId);
          if (from < 0 || toRaw < 0 || from === toRaw) return;
          const insertion = y < height / 2 ? toRaw : toRaw + 1;
          const to = from < insertion ? insertion - 1 : insertion;
          const next = [...currentOrder];
          const [moved] = next.splice(from, 1);
          next.splice(to, 0, moved);
          setManualWorkspaceOrder(next);
        }}
        onMouseEnter={() => hoveredRowKey.set(wsKey)}
        onMouseLeave={() => {
          if (hoveredRowKey() === wsKey) hoveredRowKey.set(null);
        }}
      >
        <ContextMenu
          trigger={
            <Button
              testID={`${rowId}-trigger`}
              variant="ghost"
              size="sm"
              selected={isSelected() || isBulkSelected()}
              class={`min-h-8 w-full justify-start rounded-lg px-2 py-1.5 ${
                isSelected() || isBulkSelected()
                  ? "bg-surface-sidebar-selected text-sidebar-accent-foreground"
                  : "text-sidebar-foreground/85 hover:bg-surface-sidebar-hover hover:text-sidebar-accent-foreground"
              }`}
              accessibilityLabel={rowPresentation().display.title}
              onPress={() => {
                if (isRenaming()) return;
                if (isSelectionMode()) {
                  toggleWorkspaceSelection(wsKey);
                  return;
                }
                const ws = currentWs();
                const att = workspaceAttentionSignal(ws.hostId, ws.workspaceId)();
                if (ws.unread || ws.attentionReason || att.unread || att.attentionReason) {
                  void clearWorkspaceAttention(ws.hostId, ws.workspaceId).catch(() => {});
                }
                props.onOpenWorkspace(ws);
              }}
            >
              <View testID={rowId} class="min-w-0 flex-1 flex-row items-start gap-2">
                {/* Leading 16pt visual rail */}
                <View class="h-5 w-4 shrink-0 items-center justify-center">
                  {() => {
                    if (isSelectionMode()) {
                      const bulk = isBulkSelected();
                      return (
                        <View
                          testID={`sidebar-workspace-checkbox-${wsKey}`}
                          class={`size-3.5 items-center justify-center rounded border ${
                            bulk
                              ? "border-primary bg-primary"
                              : "border-muted-foreground/60 bg-transparent"
                          }`}
                        >
                          {bulk ? (
                            <Icon name="check" size="xs" tone="primary-foreground" />
                          ) : null}
                        </View>
                      );
                    }
                    const pres = rowPresentation();
                    const ws = pres.ws;
                    if (isOutsideProjectGroup() && ws.projectId) {
                      return (
                        <View class="relative size-4 items-center justify-center">
                          <ProjectInitialTile
                            testID={`sidebar-row-project-icon-${wsKey}`}
                            hostId={ws.hostId}
                            projectId={ws.projectId}
                            name={pres.projectName ?? pres.projectObj?.displayName ?? pres.display.title}
                          />
                          {() => {
                            const state = resolveSidebarWorkspaceLeadingState(
                              currentWs(),
                              workspaceAttentionSignal(ws.hostId, ws.workspaceId)(),
                            );
                            if (state === "idle") return null;
                            const dotTone =
                              state === "needs_input"
                                ? "bg-status-dot-warning"
                                : state === "failed"
                                  ? "bg-status-dot-danger"
                                  : state === "running"
                                    ? "bg-status-dot-running"
                                    : state === "waiting"
                                      ? "bg-status-dot-warning"
                                      : "bg-primary";
                            return (
                              <View
                                testID={`${rowId}-status-${state}`}
                                class={`absolute -right-0.5 -bottom-0.5 size-2 rounded-full border border-sidebar ${dotTone}`}
                              />
                            );
                          }}
                        </View>
                      );
                    }
                    if (pres.prefs.metaRows.services) {
                      return (
                        <WorkspaceServiceSlot
                          rowId={rowId}
                          hostId={ws.hostId}
                          workspaceId={ws.workspaceId}
                          fallbackHealth={ws.serviceHealth}
                          workspace={ws}
                        />
                      );
                    }
                    const state = resolveSidebarWorkspaceLeadingState(
                      ws,
                      workspaceAttentionSignal(ws.hostId, ws.workspaceId)(),
                    );
                    if (state === "needs_input") {
                      return <Icon testID={`${rowId}-status-needs-input`} name="circle-alert" size="sm" tone="warning" />;
                    }
                    if (state === "failed") {
                      return <Icon testID={`${rowId}-status-failed`} name="circle-x" size="sm" tone="destructive" />;
                    }
                    if (state === "running") {
                      return <View testID={`${rowId}-status-running`}><StatusRing size="sm" /></View>;
                    }
                    if (state === "waiting") {
                      return <Icon testID={`${rowId}-status-waiting`} name="clock" size="sm" tone="warning" />;
                    }
                    if (state === "unread") {
                      return <View testID={`${rowId}-status-unread`} class="size-2 rounded-full bg-primary" />;
                    }
                    return <View class="size-1.5 rounded-full bg-muted-foreground/45" />;
                  }}
                </View>

                <View class="min-w-0 flex-1 gap-0.5">
                  <View class="min-h-5 min-w-0 flex-row items-center gap-1.5">
                    {() => {
                      const pres = rowPresentation();
                      if (isRenaming()) {
                        return (
                          <View
                            class="min-w-0 flex-1"
                            captureKeys={["escape"]}
                            onKeyDown={(e) => {
                              if (e.key === "Escape") inlineRenameKey.set(null);
                            }}
                          >
                            <Input
                              testID="sidebar-inline-rename-input"
                              size="sm"
                              autoFocus
                              value={renameDraft()}
                              accessibilityLabel={t("shell.sidebar.workspaceName")}
                              onChange={({ value }) => renameDraft.set(value)}
                              onSubmit={() => commitInlineRename(currentWs())}
                              onBlur={() => inlineRenameKey.set(null)}
                            />
                          </View>
                        );
                      }
                      return (
                        <>
                          <Text
                            style={{
                              fontSize: Math.max(11, uiFontSize()),
                              ...(uiFontFamily() ? { fontFamily: uiFontFamily() } : {}),
                            }}
                            class={`min-w-0 flex-1 truncate ${
                              isSelected()
                                ? "font-medium text-sidebar-accent-foreground"
                                : "text-sidebar-foreground"
                            }`}
                          >
                            {pres.display.title}
                          </Text>
                          {pres.pluginBadge ? (
                            <Text
                              testID={`${rowId}-plugin-badge`}
                              class="shrink-0 rounded bg-sidebar-accent px-1 py-0.5 text-xs text-muted-foreground"
                            >
                              {pres.pluginBadge.label}
                            </Text>
                          ) : null}
                        </>
                      );
                    }}
                  </View>

                  {() => {
                    const pres = rowPresentation();
                    const { display, projectName, badgeMode, check, checkLabel, resolvedLabels, ws } =
                      pres;
                    if (
                      !display.branch &&
                      !projectName &&
                      !badgeMode &&
                      !display.changeRequest &&
                      !check &&
                      !resolvedLabels?.length
                    ) {
                      return null;
                    }
                    return (
                      <View class="min-w-0 flex-row flex-wrap items-center gap-1.5 pt-0.5">
                        {display.branch ? (
                          <View class="min-w-0 max-w-full flex-row items-center gap-1">
                            <Icon name="git-branch" size="xs" tone="muted-foreground" />
                            <Text
                              testID={`${rowId}-branch`}
                              class="min-w-0 shrink truncate text-xs text-muted-foreground"
                            >
                              {display.branch}
                            </Text>
                          </View>
                        ) : null}
                        {projectName ? (
                          <View class="min-w-0 max-w-full flex-row items-center gap-1">
                            <Icon name="folder" size="xs" tone="muted-foreground" />
                            <Text
                              testID={`${rowId}-project`}
                              class="min-w-0 shrink truncate text-xs text-muted-foreground"
                            >
                              {projectName}
                            </Text>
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
                            <Icon name="laptop" size="xs" tone="muted-foreground" />
                          </View>
                        ) : null}
                        {display.changeRequest ? (
                          <View class="shrink-0 flex-row items-center gap-1">
                            <Icon name="git-pull-request" size="xs" tone="muted-foreground" />
                            <Text
                              testID={`${rowId}-change-request`}
                              class="text-xs text-muted-foreground tabular-nums"
                            >
                              {`#${display.changeRequest.number}`}
                            </Text>
                          </View>
                        ) : null}
                        {check ? (
                          <View testID={`${rowId}-checks`} class="shrink-0 flex-row items-center gap-1">
                            <Icon
                              name={check.icon}
                              size="xs"
                              tone={check.tone}
                              accessibilityLabel={display.showCheckText ? undefined : checkLabel}
                            />
                            {display.showCheckText ? (
                              <Text class="text-xs text-muted-foreground">{checkLabel}</Text>
                            ) : null}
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
                    );
                  }}
                </View>

                {/* Trailing slot: diff/timestamp at rest, reserved width so hover actions overlay cleanly */}
                {() => {
                  if (isRenaming()) return null;
                  const pres = rowPresentation();
                  return (
                    <View class="h-5 min-w-[18px] shrink-0 items-end justify-center">
                      {() =>
                        showHoverActions() ? null : pres.display.diff ? (
                          <View testID={`${rowId}-diff`} class="shrink-0 flex-row items-center gap-1">
                            <Text class="text-xs tabular-nums text-success">{`+${pres.display.diff.additions}`}</Text>
                            <Text class="text-xs tabular-nums text-destructive">{`−${pres.display.diff.deletions}`}</Text>
                          </View>
                        ) : pres.timeText ? (
                          <Text
                            testID={`${rowId}-timestamp`}
                            class="shrink-0 text-xs text-muted-foreground tabular-nums"
                          >
                            {pres.timeText}
                          </Text>
                        ) : null
                      }
                    </View>
                  );
                }}
              </View>
            </Button>
          }
        >
          {() => renderWorkspaceMenuItems(currentWs(), wsKey)}
        </ContextMenu>

        {/* Pointer hover trailing quick actions (Archive + More menu), rendered without nesting buttons */}
        {() =>
          showHoverActions() ? (
            <View class="absolute top-1.5 right-1.5 flex-row items-center gap-0.5 rounded-md bg-surface-sidebar-hover pl-2">
              <IconButton
                testID={`${rowId}-hover-archive`}
                icon="archive"
                size="sm"
                variant="ghost"
                accessibilityLabel={t("sidebar.workspace.actions.archive")}
                onPress={() => props.onArchiveWorkspace?.(currentWs())}
              />
              <Menu
                testID={`${rowId}-hover-menu`}
                placement="bottom"
                align="end"
                trigger={
                  <View
                    role="button"
                    accessibilityLabel={t("sidebar.workspace.actions.menu")}
                    class="size-6 items-center justify-center rounded-md hover:bg-sidebar-accent/70"
                  >
                    <Icon name="ellipsis" size="sm" tone="muted-foreground" />
                  </View>
                }
              >
                {renderWorkspaceMenuItems(currentWs(), wsKey)}
              </Menu>
            </View>
          ) : null
        }
      </View>
    );

    return (
      <WorkspaceHoverCard workspace={currentWs()} disabled={isRenaming() || isSelectionMode()}>
        {rowButton}
      </WorkspaceHoverCard>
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

  const activeFiltersCount = () =>
    (hostFilter() ? 1 : 0) +
    sidebarFilters().hostIds.length +
    sidebarFilters().projectIds.length +
    sidebarFilters().labels.length;

  return (
    <View testID="sidebar-panel" class="min-h-0 flex-1 bg-sidebar text-sidebar-foreground">
      {/* Top 36pt bar: [PanelLeft] left, [Search] + [Plus] right */}
      <WindowDragBar
        testID="sidebar-top-bar"
        safeLeft={props.safeLeft}
        minPaddingLeft={16}
        minPaddingRight={12}
        class="justify-between"
      >
        <View
          desktop={desktopAvailable ? { windowDrag: false } : undefined}
          tooltip={<Tooltip placement="bottom">{t("shell.titleBar.toggleSidebar")}</Tooltip>}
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
        </View>
        <View
          desktop={desktopAvailable ? { windowDrag: false } : undefined}
          class="flex-row items-center gap-0.5"
        >
          <View tooltip={<Tooltip placement="bottom">{t("shell.titleBar.commandCenter")}</Tooltip>}>
            <IconButton
              testID="sidebar-search-btn"
              icon="search"
              size="sm"
              variant="ghost"
              accessibilityLabel={t("shell.titleBar.commandCenter")}
              onPress={() => void commandBus.execute(COMMAND_IDS.commandCenterOpen, "button")}
            />
          </View>
          <View tooltip={<Tooltip placement="bottom">{t("shell.sidebar.itemNewWorkspace")}</Tooltip>}>
            <IconButton
              testID="sidebar-new-workspace-btn"
              icon="plus"
              size="sm"
              variant="ghost"
              accessibilityLabel={t("shell.sidebar.itemNewWorkspace")}
              onPress={() => props.onNewWorkspace?.(null)}
            />
          </View>
        </View>
      </WindowDragBar>

      {/* Plugin Sidebar Header Items (`dedupedSidebarEntries("header")`) */}
      {() => {
        const headerEntries = dedupedSidebarEntries("header");
        if (headerEntries.length === 0) return null;
        return (
          <View
            testID="sidebar-plugin-header-items"
            class="gap-0.5 border-b border-sidebar-border px-2 py-1"
          >
            {headerEntries.map((entry) => {
              let content: JSX.Element;
              try {
                content = entry.contribution.render({
                  pluginId: entry.pluginId,
                  hostIds: entry.hostIds,
                  activeHostId: activeHostForPlugin(entry.pluginId, entry.hostIds[0] ?? null),
                  t: (key, params) => translatePlugin(entry.pluginId, key, params),
                });
              } catch (err) {
                content = (
                  <Text class="px-2 py-1 text-xs text-destructive">
                    {err instanceof Error ? err.message : String(err)}
                  </Text>
                );
              }
              return (
                <View testID={`sidebar-plugin-header-${entry.pluginId}-${entry.id}`}>
                  {content}
                </View>
              );
            })}
          </View>
        );
      }}

      {/* Main Sidebar Body: active Plugin Sidebar View OR built-in Workspaces list */}
      {() => {
        const activeView = getActivePluginSidebarView();
        const viewEntries = dedupedSidebarEntries("view");
        const matchedView = activeView
          ? viewEntries.find(
              (entry) =>
                entry.pluginId === activeView.pluginId && entry.id === activeView.viewId,
            ) ?? null
          : null;

        if (matchedView) {
          const rawTitle = matchedView.contribution.title;
          const viewTitle =
            typeof rawTitle === "function"
              ? rawTitle({
                  hostIds: matchedView.hostIds,
                  t: (k, p) => translatePlugin(matchedView.pluginId, k, p),
                })
              : translatePlugin(matchedView.pluginId, rawTitle);

          let viewBody: JSX.Element;
          try {
            viewBody = matchedView.contribution.render({
              pluginId: matchedView.pluginId,
              hostIds: matchedView.hostIds,
              activeHostId: activeHostForPlugin(
                matchedView.pluginId,
                matchedView.hostIds[0] ?? null,
              ),
              t: (key, params) => translatePlugin(matchedView.pluginId, key, params),
            });
          } catch (err) {
            viewBody = (
              <View testID="plugin-sidebar-view-error" class="gap-2 p-3">
                <Text class="text-xs text-destructive">{t("sidebar.view.failed")}</Text>
                <Text class="text-xs text-muted-foreground">
                  {err instanceof Error ? err.message : String(err)}
                </Text>
                <Button
                  testID="plugin-sidebar-view-error-default-btn"
                  variant="outline"
                  size="sm"
                  onPress={() => selectDefaultSidebarView()}
                >
                  {t("sidebar.view.useDefault")}
                </Button>
              </View>
            );
          }

          return (
            <View testID="plugin-sidebar-view" class="min-h-0 flex-1">
              <View class="flex-row items-center justify-between gap-1.5 border-b border-sidebar-border px-3 py-1.5">
                <View class="min-w-0 flex-1 flex-row items-center gap-1.5">
                  <Icon
                    name={matchedView.contribution.icon ?? "blocks"}
                    size="sm"
                    tone="muted-foreground"
                  />
                  <Text
                    testID="plugin-sidebar-view-title"
                    role="header"
                    class="min-w-0 flex-1 truncate text-xs font-medium text-foreground"
                  >
                    {viewTitle}
                  </Text>
                </View>
                <Button
                  testID="sidebar-plugin-view-default-btn"
                  variant="ghost"
                  size="sm"
                  accessibilityLabel={t("sidebar.view.useDefault")}
                  onPress={() => selectDefaultSidebarView()}
                >
                  <View class="flex-row items-center gap-1">
                    <Icon name="arrow-left" size="xs" tone="muted-foreground" />
                    <Text class="text-xs text-muted-foreground">
                      {t("settings.appearance.sidebar.view.default")}
                    </Text>
                  </View>
                </Button>
              </View>
              <View class="min-h-0 flex-1">{viewBody}</View>
            </View>
          );
        }

        return (
          <>
            {/* Workspaces section header + Display Preferences popover */}
      <View
        class="flex-row items-center justify-between pr-3 pl-4 pt-2 pb-1"
        onMouseEnter={() => sectionHovered.set(true)}
        onMouseLeave={() => sectionHovered.set(false)}
      >
        <View class="flex-row items-center gap-1.5">
          <Button
            testID="sidebar-section-workspaces-toggle"
            variant="ghost"
            size="sm"
            class="h-auto min-h-5 rounded px-0 py-0 hover:bg-transparent"
            accessibilityLabel={t("shell.sidebar.title")}
            onPress={() => workspacesSectionCollapsed.update((v) => !v)}
          >
            <View class="flex-row items-center gap-1">
              <Text
                role="header"
                class={`text-xs font-normal ${sectionHovered() ? "text-foreground" : "text-muted-foreground"}`}
              >
                {t("shell.sidebar.title")}
              </Text>
              {() =>
                sectionHovered() || workspacesSectionCollapsed() ? (
                  <Icon
                    name={workspacesSectionCollapsed() ? "chevron-right" : "chevron-down"}
                    size="xs"
                    tone="muted-foreground"
                  />
                ) : null
              }
            </View>
          </Button>
          {() => (directoryLoading() ? <Spinner size="sm" /> : null)}
        </View>

        <Popover
          testID="sidebar-configure-btn"
          open={displayPrefsOpen()}
          onOpenChange={({ open }) => displayPrefsOpen.set(open)}
          placement="right"
          align="start"
          trigger={
            <View
              accessibilityLabel={t("shell.sidebar.displayPrefs")}
              class={`relative size-7 items-center justify-center rounded-md hover:bg-sidebar-accent/70 ${
                displayPrefsOpen() ? "bg-sidebar-accent" : ""
              }`}
            >
              <Icon name="settings-2" size="sm" tone="muted-foreground" />
              {() =>
                activeFiltersCount() > 0 ? (
                  <View class="absolute top-1 right-1 size-1.5 rounded-full bg-primary" />
                ) : null
              }
            </View>
          }
        >
          <View class="w-[232px] gap-1 p-1">
            <Input
              testID="sidebar-search-input"
              size="sm"
              value={sidebarSearch()}
              placeholder={t("shell.sidebar.searchPlaceholder")}
              accessibilityLabel={t("shell.sidebar.searchPlaceholder")}
              onChange={({ value }) => setSidebarSearch(value)}
            />

            <View class="gap-0.5 pt-0.5">
              <View class="min-h-[30px] flex-row items-center justify-between gap-2 rounded-md px-2 hover:bg-accent/50">
                <Text class="text-xs text-foreground">{t("sidebar.display.grouping.label")}</Text>
                <Select
                  testID="sidebar-group-select"
                  variant="ghost"
                  size="sm"
                  presentation="auto"
                  value={sidebarGroupMode()}
                  accessibilityLabel={t("sidebar.display.grouping.label")}
                  items={[
                    { value: "project", title: t("sidebar.display.grouping.project") },
                    { value: "status", title: t("sidebar.display.grouping.status") },
                    { value: "none", title: t("sidebar.display.grouping.none") },
                  ]}
                  onChange={({ value }) => {
                    if (value === "project" || value === "status" || value === "none") {
                      setSidebarGroupMode(value);
                    }
                  }}
                />
              </View>

              <View class="min-h-[30px] flex-row items-center justify-between gap-2 rounded-md px-2 hover:bg-accent/50">
                <Text class="text-xs text-foreground">{t("sidebar.display.sort.label")}</Text>
                <Select
                  testID="sidebar-sort-select"
                  variant="ghost"
                  size="sm"
                  presentation="auto"
                  value={sidebarSortMode()}
                  accessibilityLabel={t("sidebar.display.sort.label")}
                  items={[
                    { value: "manual", title: t("sidebar.display.sort.manual") },
                    { value: "created", title: t("sidebar.display.sort.created") },
                    { value: "lastPrompt", title: t("sidebar.display.sort.lastPrompt") },
                    { value: "status", title: t("sidebar.display.sort.status") },
                    { value: "statusChange", title: t("sidebar.display.sort.statusChange") },
                  ]}
                  onChange={({ value }) => {
                    if (
                      value === "manual" ||
                      value === "created" ||
                      value === "lastPrompt" ||
                      value === "status" ||
                      value === "statusChange"
                    ) {
                      setSidebarSortMode(value);
                    }
                  }}
                />
              </View>

              <View class="min-h-[30px] flex-row items-center justify-between gap-2 rounded-md px-2 hover:bg-accent/50">
                <Text class="text-xs text-foreground">{t("sidebar.display.titleSource.label")}</Text>
                <Select
                  testID="sidebar-title-source-select"
                  variant="ghost"
                  size="sm"
                  presentation="auto"
                  value={sidebarTitleSource()}
                  accessibilityLabel={t("sidebar.display.titleSource.label")}
                  items={[
                    { value: "title", title: t("sidebar.display.titleSource.title") },
                    { value: "branch", title: t("sidebar.display.titleSource.branch") },
                  ]}
                  onChange={({ value }) => {
                    if (value === "title" || value === "branch") {
                      setSidebarTitleSource(value);
                    }
                  }}
                />
              </View>

              <SidebarRowDisplayMenu />
            </View>

            {() => {
              const allHosts = hosts();
              if (allHosts.length <= 1) return null;
              return (
                <>
                  <View class="min-h-[30px] flex-row items-center justify-between gap-2 rounded-md px-2 hover:bg-accent/50">
                    <Text class="text-xs text-foreground">
                      {t("sidebar.display.hostFilter.label")}
                    </Text>
                    <Select
                      testID="sidebar-host-filter-select"
                      variant="ghost"
                      size="sm"
                      presentation="auto"
                      value={hostFilter() ?? "__all__"}
                      accessibilityLabel={t("sidebar.display.hostFilter.label")}
                      items={[
                        { value: "__all__", title: t("sidebar.display.hostFilter.all") },
                        ...allHosts.map((h) => ({ value: h.hostId, title: h.label })),
                      ]}
                      onChange={({ value }) => {
                        setHostFilter(!value || value === "__all__" ? null : value);
                      }}
                    />
                  </View>

                  <View class="min-h-[30px] flex-row items-center justify-between gap-2 px-2">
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

            {() => {
              const allProjects = projectsMirror();
              if (allProjects.length <= 1) return null;
              const selectedProj = sidebarFilters().projectIds[0] ?? "__all__";
              return (
                <View class="min-h-[30px] flex-row items-center justify-between gap-2 rounded-md px-2 hover:bg-accent/50">
                  <Text class="text-xs text-foreground">
                    {t("sidebar.display.projectFilter.label")}
                  </Text>
                  <Select
                    testID="sidebar-project-filter-select"
                    variant="ghost"
                    size="sm"
                    presentation="auto"
                    value={selectedProj}
                    accessibilityLabel={t("sidebar.display.projectFilter.label")}
                    items={[
                      { value: "__all__", title: t("sidebar.display.projectFilter.all") },
                      ...allProjects.map((p) => ({
                        value: p.projectId,
                        title: p.customName ?? p.displayName,
                      })),
                    ]}
                    onChange={({ value }) => {
                      setSidebarFilters({
                        projectIds: !value || value === "__all__" ? [] : [value],
                      });
                    }}
                  />
                </View>
              );
            }}

            {() => {
              const labels = mergedLabelsMirror();
              const activeLabels = sidebarFilters().labels;
              if (labels.length === 0 && activeLabels.length === 0) return null;
              return (
                <View class="gap-1 px-2 py-1">
                  <View class="flex-row items-center justify-between">
                    <Text class="text-xs text-muted-foreground">{t("workspaceLabels.title")}</Text>
                    {activeLabels.length > 0 ? (
                      <Button
                        testID="sidebar-label-filter-clear"
                        variant="ghost"
                        size="sm"
                        class="h-auto min-h-5 px-1 py-0 text-xs"
                        onPress={() => setSidebarFilters({ labels: [] })}
                      >
                        {t("workspaceLabels.filter.clear")}
                      </Button>
                    ) : null}
                  </View>
                  <View class="flex-row flex-wrap gap-1">
                    {labels.map((lbl) => {
                      const active = activeLabels.includes(lbl.name);
                      return (
                        <Button
                          testID={`sidebar-label-filter-${lbl.name}`}
                          variant={active ? "secondary" : "outline"}
                          size="sm"
                          onPress={() => {
                            const next = active
                              ? activeLabels.filter((n) => n !== lbl.name)
                              : [...activeLabels, lbl.name];
                            setSidebarFilters({ labels: next });
                          }}
                        >
                          <View class="flex-row items-center gap-1.5">
                            <View
                              class="size-2 rounded-full"
                              style={{ backgroundColor: lbl.color }}
                            />
                            <Text class="text-xs text-foreground">{lbl.name}</Text>
                          </View>
                        </Button>
                      );
                    })}
                  </View>
                </View>
              );
            }}

            <Separator />

            <View class="min-h-[30px] flex-row items-center justify-between gap-2 px-2">
              <Text class="text-xs text-foreground">
                {t("sidebar.display.showBackground")}
              </Text>
              <Switch
                testID="sidebar-show-background-switch"
                checked={sidebarFilters().showBackground}
                accessibilityLabel={t("sidebar.display.showBackground")}
                onChange={({ checked }) => setSidebarFilters({ showBackground: checked })}
              />
            </View>

            <Button
              testID="sidebar-manage-labels-btn"
              variant="ghost"
              size="sm"
              class="min-h-[30px] w-full justify-start px-2"
              onPress={() => {
                displayPrefsOpen.set(false);
                labelManagerOpen.set(true);
              }}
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
          hasActiveFilter(),
          sidebarGroupMode(),
          pinnedExpanded(),
          expandedGroups(),
          workspacesSectionCollapsed(),
        )}
      >
        {(item) => {
          const rowStructureKey = computed(() => {
            const r = item();
            if (r.kind === "workspace") return `workspace:${r.key}`;
            if (r.kind === "groupHeader") {
              return `groupHeader:${r.key}:${r.title}:${r.projectId ?? ""}`;
            }
            if (r.kind === "groupMore") {
              return `groupMore:${r.key}:${r.expanded}:${r.hiddenCount}`;
            }
            return `${r.kind}:${r.key}`;
          });
          return (
            <View>
              {() => {
                rowStructureKey();
                const row = untracked(() => item());
                if (row.kind === "emptyFiltered") {
                  return (
                    <View testID="sidebar-empty-filtered" class="gap-1.5 px-1 py-2">
                      <Button
                        testID="sidebar-clear-filters-btn"
                        variant="ghost"
                        size="sm"
                        class="h-auto w-full justify-start rounded-lg px-2 py-2 hover:bg-surface-sidebar-hover"
                        onPress={() => {
                          setSidebarSearch("");
                          setHostFilter(null);
                          setSidebarFilters({ projectIds: [], labels: [] });
                        }}
                      >
                        <View class="min-w-0 flex-1 flex-row items-start gap-2">
                          <View class="h-5 w-4 shrink-0 items-center justify-center">
                            <Icon name="funnel-x" size="md" tone="muted-foreground" />
                          </View>
                          <View class="min-w-0 flex-1 gap-0.5">
                            <Text class="text-sm text-foreground">
                              {t("sidebar.filterEmpty.clear")}
                            </Text>
                            <Text class="text-xs text-muted-foreground">
                              {t("sidebar.filterEmpty.title")}
                            </Text>
                          </View>
                        </View>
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
                if (row.kind === "projectNewWorkspace") {
                  return (
                    <Button
                      testID={`sidebar-project-empty-new-${row.groupId}`}
                      variant="ghost"
                      size="sm"
                      class="min-h-[30px] w-full justify-start rounded-lg px-2 py-1 pl-6 hover:bg-surface-sidebar-hover"
                      onPress={() => props.onNewWorkspace?.(row.projectId)}
                    >
                      <View class="flex-row items-center gap-2">
                        <Icon name="plus" size="sm" tone="muted-foreground" />
                        <Text class="text-[13px] text-muted-foreground">
                          {t("sidebar.actions.newWorkspace")}
                        </Text>
                      </View>
                    </Button>
                  );
                }
                if (row.kind === "groupMore") {
                  return (
                    <Button
                      testID={`sidebar-group-more-${row.groupId}`}
                      variant="ghost"
                      size="sm"
                      class="w-full justify-start px-2 text-xs text-muted-foreground"
                      onPress={() => toggleGroupExpanded(row.groupId)}
                    >
                      {row.expanded
                        ? t("sidebar.workspace.actions.showLess")
                        : t("sidebar.workspace.actions.showMoreCount", { count: row.hiddenCount })}
                    </Button>
                  );
                }
                if (row.kind === "emptyWorkspaces") {
                  const showQuickStart =
                    projectsMirror().length === 0 && !sidebarSearch().trim();
                  return (
                    <View class="gap-1.5 px-1 py-2">
                      {showQuickStart ? (
                        <>
                          <Button
                            testID="sidebar-empty-add-project-card"
                            variant="ghost"
                            size="sm"
                            class="h-auto w-full justify-start rounded-lg px-2 py-2 text-left hover:bg-surface-sidebar-hover"
                            onPress={() => {
                              displayPrefsOpen.set(false);
                              props.onAddProject?.();
                            }}
                          >
                            <View class="min-w-0 flex-1 flex-row items-start gap-2">
                              <View class="h-5 w-4 shrink-0 items-center justify-center">
                                <Icon name="folder-plus" size="md" tone="muted-foreground" />
                              </View>
                              <View class="min-w-0 flex-1 gap-0.5">
                                <Text class="text-sm text-foreground">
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
                            class="h-auto w-full justify-start rounded-lg px-2 py-2 text-left hover:bg-surface-sidebar-hover"
                            onPress={() => openImportSessionSheet()}
                          >
                            <View class="min-w-0 flex-1 flex-row items-start gap-2">
                              <View class="h-5 w-4 shrink-0 items-center justify-center">
                                <Icon name="import" size="md" tone="muted-foreground" />
                              </View>
                              <View class="min-w-0 flex-1 gap-0.5">
                                <Text class="text-sm text-foreground">
                                  {t("newWorkspace.importSession")}
                                </Text>
                                <Text class="text-xs text-muted-foreground">
                                  {t("shell.sidebar.emptyImportSessionDesc")}
                                </Text>
                              </View>
                            </View>
                          </Button>
                        </>
                      ) : (
                        <Text class="px-2 pt-1 text-xs text-muted-foreground">
                          {t("shell.sidebar.emptyWorkspaces")}
                        </Text>
                      )}
                    </View>
                  );
                }
                if (row.kind === "groupHeader") {
                  const collapsed = Boolean(collapsedGroups()[row.groupId]);
                  const project =
                    !row.isNoProject && row.projectId
                      ? projectsMirror().find(
                          (entry) =>
                            entry.projectId === row.projectId &&
                            `${entry.hostId}:${entry.projectId}` === row.groupId,
                        )
                      : undefined;
                  const statusMeta = row.statusBucket
                    ? STATUS_GROUP_ICON[row.statusBucket] ?? STATUS_GROUP_ICON.idle
                    : null;

                  const groupHovered = () => hoveredGroupId() === row.groupId;
                  const headerRow = (
                    <View
                      testID={`sidebar-group-${row.groupId}`}
                      class="min-h-[30px] flex-row items-center justify-between gap-1 rounded-lg px-2 py-1 hover:bg-surface-sidebar-hover"
                      onMouseEnter={() => hoveredGroupId.set(row.groupId)}
                      onMouseLeave={() => {
                        if (hoveredGroupId() === row.groupId) hoveredGroupId.set(null);
                      }}
                    >
                      <Button
                        testID={`sidebar-group-toggle-${row.groupId}`}
                        variant="ghost"
                        size="sm"
                        class="min-h-6 flex-1 justify-start gap-2 px-0 py-0 hover:bg-transparent"
                        accessibilityLabel={row.title}
                        onPress={() => {
                          const cur = item();
                          toggleGroupCollapsed(
                            cur.kind === "groupHeader" ? cur.groupId : row.groupId,
                          );
                        }}
                      >
                        <View class="min-w-0 flex-1 flex-row items-center gap-2">
                          {row.groupId === PINNED_GROUP_ID ? (
                            <Icon name="pin" size="sm" tone="muted-foreground" />
                          ) : row.isNoProject ? (
                            <Icon name="folder-dashed" size="sm" tone="muted-foreground" />
                          ) : statusMeta ? (
                            <Icon name={statusMeta.icon} size="sm" tone={statusMeta.tone} />
                          ) : project ? (
                            <ProjectInitialTile
                              hostId={project.hostId}
                              projectId={project.projectId}
                              name={row.title}
                            />
                          ) : (
                            <Icon name="folder" size="sm" tone="muted-foreground" />
                          )}
                          <Text class="min-w-0 flex-1 truncate text-[13px] font-medium text-muted-foreground">
                            {row.title}
                          </Text>
                        </View>
                      </Button>
                      <View class="flex-row items-center gap-0.5">
                        {() =>
                          groupHovered() ? (
                            <>
                              {row.groupId !== PINNED_GROUP_ID && !row.statusBucket ? (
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
                              ) : null}
                              {project ? (
                                <IconButton
                                  testID={`sidebar-group-edit-${row.groupId}`}
                                  icon="pencil"
                                  size="sm"
                                  variant="ghost"
                                  accessibilityLabel={t("shell.sidebar.editProject")}
                                  onPress={() => props.onEditProject?.(project)}
                                />
                              ) : null}
                            </>
                          ) : null
                        }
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

                  if (!project) return headerRow;
                  return (
                    <ContextMenu trigger={headerRow}>
                      <MenuItem
                        icon="pencil"
                        onSelect={() => props.onEditProject?.(project)}
                      >
                        {t("shell.sidebar.editProject")}
                      </MenuItem>
                      <MenuItem
                        icon="settings"
                        onSelect={() => navigate({ kind: "settings", section: "projects" })}
                      >
                        {t("sidebar.project.actions.openSettings")}
                      </MenuItem>
                      <MenuItem
                        icon="folder-open"
                        disabled={!canUseNativePathActions(project.hostId)}
                        onSelect={() => {
                          void revealWithDefaultFileManager(project.hostId, project.rootPath);
                        }}
                      >
                        {t("sidebar.project.actions.openFolder")}
                      </MenuItem>
                      <MenuSeparator />
                      <MenuItem
                        icon="trash"
                        destructive
                        onSelect={() => void handleRemoveProject(project)}
                      >
                        {t("sidebar.project.actions.remove")}
                      </MenuItem>
                    </ContextMenu>
                  );
                }
                return (
                  <View
                    class={(() => {
                      const cur = item();
                      return cur.kind === "workspace" && cur.indented ? "pl-1" : "";
                    })()}
                  >
                    {renderWorkspaceRow(() => {
                      const cur = item();
                      return cur.kind === "workspace" ? cur : row;
                    })}
                  </View>
                );
              }}
            </View>
          );
        }}
      </List>
          </>
        );
      }}

      {/* Optional Plugin sidebar view switchers */}
      {() => {
        const pluginEntries = dedupedSidebarEntries("view");
        if (pluginEntries.length === 0) return null;
        const activeView = getActivePluginSidebarView();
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
              const isSelected = Boolean(
                activeView &&
                activeView.pluginId === entry.pluginId &&
                activeView.viewId === entry.id,
              );
              return (
                <Button
                  testID={`sidebar-plugin-${entry.pluginId}-${entry.id}`}
                  variant="ghost"
                  size="sm"
                  selected={isSelected}
                  class={`w-full justify-start gap-2 px-2 ${
                    isSelected ? "bg-surface-sidebar-selected" : ""
                  }`}
                  onPress={() => {
                    if (isSelected) {
                      selectDefaultSidebarView();
                    } else {
                      selectPluginSidebarView(entry.pluginId, entry.id);
                    }
                  }}
                >
                  <Icon
                    name={entry.contribution.icon ?? "blocks"}
                    size="sm"
                    tone={isSelected ? "foreground" : "muted-foreground"}
                  />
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
          <View
            testID="workspace-selection-toast"
            class="mx-2 mb-1 flex-row items-center gap-2 rounded-lg border border-border bg-card px-3 py-2"
          >
            <Text class="min-w-0 flex-1 text-xs text-foreground">
              {t("shell.sidebar.selectedCount", { count: selected.length })}
            </Text>
            <Button
              testID="workspace-selection-archive"
              variant="destructive"
              size="sm"
              onPress={() => {
                if (props.onArchiveWorkspace) {
                  for (const workspace of workspacesMirror()) {
                    if (selected.includes(`${workspace.hostId}:${workspace.workspaceId}`)) {
                      props.onArchiveWorkspace(workspace);
                    }
                  }
                }
                clearWorkspaceSelection();
              }}
            >
              {t("shell.sidebar.archiveSelected")}
            </Button>
            <IconButton
              icon="x"
              size="sm"
              variant="ghost"
              accessibilityLabel={t("shell.sidebar.clearSelection")}
              onPress={() => clearWorkspaceSelection()}
            />
          </View>
        );
      }}

      {/* Worktree setup callout above footer */}
      {props.activeWorkspace ? (
        <WorktreeSetupCallout
          activeWorkspace={props.activeWorkspace}
          onOpenProjectSettings={() => navigate({ kind: "settings", section: "projects" })}
        />
      ) : null}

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
              {pluginEntries.map((entry) => {
                let content: JSX.Element;
                try {
                  content = entry.contribution.render({
                    pluginId: entry.pluginId,
                    hostIds: entry.hostIds,
                    activeHostId: activeHostForPlugin(entry.pluginId, entry.hostIds[0] ?? null),
                    t: (key, params) => translatePlugin(entry.pluginId, key, params),
                  });
                } catch (err) {
                  content = (
                    <Text class="px-2 py-1 text-xs text-destructive">
                      {err instanceof Error ? err.message : String(err)}
                    </Text>
                  );
                }
                return (
                  <View testID={`sidebar-plugin-footer-${entry.pluginId}-${entry.id}`}>
                    {content}
                  </View>
                );
              })}
            </View>
          );
        }}

        <View class="flex-row items-center justify-between px-1 pt-0.5">
          {/* Left icon group: Add Project, Hosts, Schedules, Archived, Plugins (overflows on narrow width) */}
          <View class="flex-row items-center gap-0.5">
            <View tooltip={<Tooltip placement="top">{t("composerDeep.addProjectButton")}</Tooltip>}>
              <IconButton
                testID="sidebar-add-project-btn"
                icon="folder-plus"
                size="sm"
                variant="ghost"
                accessibilityLabel={t("composerDeep.addProjectButton")}
                onPress={() => props.onAddProject?.()}
              />
            </View>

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
                {() =>
                  hosts().length > 4 ? (
                    <Input
                      testID="sidebar-hosts-search-input"
                      size="sm"
                      value={hostSearchQuery()}
                      placeholder={t("sidebar.host.searchPlaceholder")}
                      accessibilityLabel={t("sidebar.host.searchPlaceholder")}
                      onChange={({ value }) => hostSearchQuery.set(value)}
                    />
                  ) : null
                }
                {() => {
                  const q = hostSearchQuery().trim().toLowerCase();
                  const list = hosts().filter(
                    (h) => !q || h.label.toLowerCase().includes(q) || h.url.toLowerCase().includes(q),
                  );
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

            {() => {
              const narrow = sidebarWidth() <= 236;
              if (narrow) return null;
              return (
                <>
                  <View tooltip={<Tooltip placement="top">{t("schedules.navLabel")}</Tooltip>}>
                    <IconButton
                      testID="sidebar-schedules-btn"
                      icon="calendar-clock"
                      size="sm"
                      variant="ghost"
                      accessibilityLabel={t("schedules.navLabel")}
                      onPress={() => void commandBus.execute(COMMAND_IDS.navSchedules, "button")}
                    />
                  </View>

                  <View tooltip={<Tooltip placement="top">{t("shell.archive.dialogTitle")}</Tooltip>}>
                    <IconButton
                      testID="sidebar-archived-btn"
                      icon="archive"
                      size="sm"
                      variant="ghost"
                      accessibilityLabel={t("shell.archive.dialogTitle")}
                      onPress={() => props.onOpenArchived?.()}
                    />
                  </View>

                  <View tooltip={<Tooltip placement="top">{t("sidebar.plugins.title")}</Tooltip>}>
                    <IconButton
                      testID="sidebar-plugins-btn"
                      icon="blocks"
                      size="sm"
                      variant="ghost"
                      accessibilityLabel={t("sidebar.plugins.title")}
                      onPress={() => navigate({ kind: "plugins" })}
                    />
                  </View>
                </>
              );
            }}
          </View>

          {/* Right icon group: Overflow (when narrow), Help & Support, Settings */}
          <View class="flex-row items-center gap-0.5">
            {() =>
              sidebarWidth() <= 236 ? (
                <Menu
                  testID="sidebar-footer-overflow-btn"
                  placement="top"
                  align="end"
                  trigger={
                    <View
                      accessibilityLabel={t("sidebar.actions.moreActions")}
                      class="size-7 items-center justify-center rounded-md hover:bg-sidebar-accent/70"
                    >
                      <Icon name="more-horizontal" size="sm" tone="muted-foreground" />
                    </View>
                  }
                >
                  <MenuItem
                    icon="calendar-clock"
                    onSelect={() => void commandBus.execute(COMMAND_IDS.navSchedules, "menu")}
                  >
                    {t("schedules.navLabel")}
                  </MenuItem>
                  <MenuItem icon="archive" onSelect={() => props.onOpenArchived?.()}>
                    {t("shell.archive.dialogTitle")}
                  </MenuItem>
                  <MenuItem
                    icon="blocks"
                    onSelect={() => navigate({ kind: "plugins" })}
                  >
                    {t("sidebar.plugins.title")}
                  </MenuItem>
                </Menu>
              ) : null
            }

            <Menu
              testID="sidebar-help-btn"
              placement="top"
              align="end"
              trigger={
                <View
                  accessibilityLabel={t("shell.sidebar.helpSupport")}
                  class="size-7 items-center justify-center rounded-md hover:bg-sidebar-accent/70"
                >
                  <Icon name="help-circle" size="sm" tone="muted-foreground" />
                </View>
              }
            >
              <MenuItem
                icon="keyboard"
                shortcut="?"
                onSelect={() => void commandBus.execute(COMMAND_IDS.keyboardShortcuts, "menu")}
              >
                {t("sidebar.help.shortcuts")}
              </MenuItem>
              <MenuItem
                icon="stethoscope"
                onSelect={() => navigate({ kind: "settings", section: "about" })}
              >
                {t("shell.sidebar.diagnostics")}
              </MenuItem>
              <MenuItem
                icon="sparkles"
                onSelect={() => navigate({ kind: "settings", section: "about" })}
              >
                {t("sidebar.help.whatsNew")}
              </MenuItem>
              <MenuItem icon="rotate-ccw" onSelect={() => reopenOnboarding()}>
                {t("shell.sidebar.reopenWelcome")}
              </MenuItem>
              <MenuSeparator />
              <MenuItem
                icon="palette"
                onSelect={() => void commandBus.execute(COMMAND_IDS.navGallery, "menu")}
              >
                {t("shell.sidebar.itemGallery")}
              </MenuItem>
            </Menu>

            <View tooltip={<Tooltip placement="top">{t("shell.sidebar.itemSettings")}</Tooltip>}>
              <IconButton
                testID="sidebar-settings-btn"
                icon="settings"
                size="sm"
                variant="ghost"
                accessibilityLabel={t("shell.sidebar.itemSettings")}
                onPress={() => void commandBus.execute(COMMAND_IDS.navSettings, "button")}
              />
            </View>
          </View>
        </View>
      </View>

      <Dialog
        testID="sidebar-rename-dialog"
        open={renamingWorkspace() !== null}
        accessibilityLabel={t("shell.sidebar.renameWorkspace")}
        closeOnEscape
        class="m-auto w-full max-w-md rounded-xl border border-border bg-background p-4 shadow-lg"
        onOpenChange={({ open }) => {
          if (!open) renamingWorkspace.set(null);
        }}
      >
        <View class="gap-3">
          <Text role="header" class="text-base font-semibold text-foreground">
            {t("shell.sidebar.renameWorkspace")}
          </Text>
          <Input
            testID="sidebar-rename-input"
            value={renameDraft()}
            accessibilityLabel={t("shell.sidebar.workspaceName")}
            onChange={({ value }) => renameDraft.set(value)}
          />
          <View class="flex-row justify-end gap-2">
            <Button variant="ghost" size="sm" onPress={() => renamingWorkspace.set(null)}>
              {t("shell.sidebar.cancel")}
            </Button>
            <Button
              variant="primary"
              size="sm"
              onPress={() => {
                const ws = renamingWorkspace();
                const title = renameDraft().trim();
                if (!ws || !title) return;
                void HostRuntime.getApi(ws.hostId)
                  .setWorkspaceTitle(ws.workspaceId, title)
                  .then(() => {
                    renamingWorkspace.set(null);
                    void refreshDirectoryMirror();
                  });
              }}
            >
              {t("shell.sidebar.save")}
            </Button>
          </View>
        </View>
      </Dialog>
      <WorkspaceLabelManagerModal
        open={labelManagerOpen()}
        onClose={() => labelManagerOpen.set(false)}
      />
    </View>
  );
}

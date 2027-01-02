import {
  computed,
  List,
  signal,
  Text,
  untracked,
  View,
  windowSize,
  type JSX,
} from "nsh";
import { t } from "nsh/i18n";
import { HostRuntime } from "lyrel-native";
import { navigate } from "../router";
import { openImportSessionSheet } from "../store/shell_navigation_store";
import {
  hostFilter,
  manualWorkspaceOrder,
  setHostFilter,
  setShellStatusBanner,
  setSidebarFilters,
  setSidebarGroupMode,
  setSidebarSearch,
  setSidebarSortMode,
  sidebarFilters,
  sidebarGroupMode,
  sidebarSearch,
  sidebarSortMode,
  sidebarTitleSource,
} from "../store";
import {
  AlertDialog,
  Button,
  ContextMenu,
  Dialog,
  Icon,
  IconButton,
  Input,
  MenuItem,
  MenuSeparator,
  Spinner,
} from "../ui";
import {
  openWithDefaultApplication,
  revealWithDefaultFileManager,
} from "../editor";
import {
  activeHostForPlugin,
  dedupedSidebarEntries,
  getActivePluginSidebarView,
  selectDefaultSidebarView,
  translatePlugin,
} from "../plugins";
import {
  directoryLoading,
  hostsMirror,
  projectsMirror,
  refreshDirectoryMirror,
  workspacesMirror,
  type DirectoryProjectView,
  type DirectoryWorkspaceView,
} from "../store/workspace_catalog_store";
import { WorkspaceLabelManagerModal } from "./WorkspaceLabelManagerModal";
import {
  filterSidebarWorkspaces,
  sidebarWorkspaceTitle,
  sortSidebarWorkspaces,
} from "../store/sidebar_view_store";
import {
  buildSidebarFlatRows,
  PINNED_GROUP_ID,
  STATUS_GROUP_ICON,
  type SidebarFlatRow,
} from "../sidebar/sidebar_row_projection";
import { SidebarDisplayPreferencesMenu } from "../sidebar/SidebarDisplayPreferencesMenu";
import { SidebarFooter } from "../sidebar/SidebarFooter";
import { SidebarHeader } from "../sidebar/SidebarHeader";
import { ProjectInitialTile, SidebarWorkspaceRow } from "../sidebar/SidebarWorkspaceRow";
import { WorkspaceServiceSlot } from "../sidebar/WorkspaceServiceSlot";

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
  /** Active workspace getter for contextual sidebar callouts. */
  activeWorkspace?: () => DirectoryWorkspaceView | null;
}

/**
 * Thin orchestrator for the full-height Left **Sidebar**:
 * - Owns host-level group collapse/expand and row interaction state dictionaries
 *   keyed by stable domain IDs so virtualized `<List>` rows stay signal-free.
 * - Composes `SidebarHeader`, `SidebarDisplayPreferencesMenu`, `SidebarWorkspaceRow`,
 *   and `SidebarFooter`.
 */
export function Sidebar(props: SidebarProps): JSX.Element {
  const displayPrefsOpen = signal(false);
  const collapsedGroups = signal<Record<string, boolean>>({});
  const expandedGroups = signal<Record<string, boolean>>({});
  const workspacesSectionCollapsed = signal(false);
  const sectionHovered = signal(false);
  const hoveredGroupId = signal<string | null>(null);
  const renamingWorkspace = signal<DirectoryWorkspaceView | null>(null);
  const inlineRenameKey = signal<string | null>(null);
  const renameDraft = signal("");
  const hoveredRowKey = signal<string | null>(null);
  const labelManagerOpen = signal(false);
  const pinnedExpanded = signal(false);

  const visibleHostCount = () => {
    const filter = hostFilter();
    const all = hostsMirror();
    return filter ? all.filter((h) => h.hostId === filter).length : all.length;
  };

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

  const filteredWorkspaceIds = () => filteredWorkspaces().map((item) => item.workspaceId);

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

  const activeFiltersCount = () =>
    (hostFilter() ? 1 : 0) +
    sidebarFilters().hostIds.length +
    sidebarFilters().projectIds.length +
    sidebarFilters().labels.length;

  return (
    <View testID="sidebar-panel" class="min-h-0 flex-1 bg-sidebar text-sidebar-foreground">
      <SidebarHeader
        onToggleSidebar={props.onToggleSidebar}
        onNewWorkspace={props.onNewWorkspace}
      />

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

              <SidebarDisplayPreferencesMenu
                open={displayPrefsOpen}
                onOpenChange={(open) => displayPrefsOpen.set(open)}
                activeFiltersCount={activeFiltersCount}
                onOpenLabelManager={() => labelManagerOpen.set(true)}
              />
            </View>

            {/* Virtualized Workspace List grouped by Project */}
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
                          <SidebarWorkspaceRow
                            getRow={() => {
                              const cur = item();
                              return cur.kind === "workspace" ? cur : row;
                            }}
                            visibleHostCount={visibleHostCount}
                            hasActiveFilter={hasActiveFilter}
                            filteredWorkspaceIds={filteredWorkspaceIds}
                            hoveredRowKey={hoveredRowKey}
                            setHoveredRowKey={(key) => hoveredRowKey.set(key)}
                            inlineRenameKey={inlineRenameKey}
                            setInlineRenameKey={(key) => inlineRenameKey.set(key)}
                            renameDraft={renameDraft}
                            setRenameDraft={(value) => renameDraft.set(value)}
                            onCommitInlineRename={commitInlineRename}
                            canUseNativePathActions={canUseNativePathActions}
                            onRunNativePathAction={runNativePathAction}
                            onOpenWorkspace={props.onOpenWorkspace}
                            onOpenWorkspaceInNewWindow={props.onOpenWorkspaceInNewWindow}
                            onCopyWorkspaceLink={props.onCopyWorkspaceLink}
                            onBeginRename={beginRename}
                            onArchiveWorkspace={props.onArchiveWorkspace}
                          />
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

      <SidebarFooter
        activeWorkspace={props.activeWorkspace}
        onAddProject={props.onAddProject}
        onOpenArchived={props.onOpenArchived}
        onArchiveWorkspace={props.onArchiveWorkspace}
      />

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

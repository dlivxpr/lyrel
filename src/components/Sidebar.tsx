import { List, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { COMMAND_IDS, commandBus } from "../actions";
import { isMultiWindowSupported } from "../router";
import {
  getHostBadgeMode,
  hostFilter,
  moveSidebarFooterItem,
  moveSidebarHeaderItem,
  resolveHostBadgeMode,
  resolveLabelsForWorkspace,
  setHostBadgeMode,
  setHostFilter,
  setShowHostBadges,
  setSidebarFooterItemVisible,
  setSidebarHeaderItemVisible,
  setSidebarSearch,
  setSidebarSortMode,
  shiftSidebarFooterItem,
  shiftSidebarHeaderItem,
  showHostBadges,
  sidebarFooterItems,
  sidebarHeaderItems,
  sidebarSearch,
  sidebarSortMode,
  sortWorkspaces,
  type HostBadgeMode,
  type SidebarFooterItemId,
  type SidebarHeaderItemId,
} from "../store";
import {
  Badge,
  Button,
  ContextMenu,
  Empty,
  Icon,
  IconButton,
  Input,
  LabelChip,
  ListItem,
  MenuItem,
  MenuSeparator,
  Popover,
  Select,
  Separator,
  Spinner,
  StatusPill,
  Switch,
} from "../ui";
import { UsageSidebarItem } from "../usage";
import { workspaceServiceHealthSummary } from "../automation/scripts";
import {
  activeHostForPlugin,
  dedupedSidebarEntries,
  resolveWorkspaceRowPluginBadge,
  translatePlugin,
} from "../plugins";
import {
  directoryLoading,
  hostsMirror,
  mergedLabelsMirror,
  workspacesMirror,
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
  /** Called when a user clicks Add Project / New Workspace. */
  onNewWorkspace?: () => void;
  /** Called when a user clicks Add Project. */
  onAddProject?: () => void;
  /** Called when a user opens the Archived Workspaces & Recovery dialog. */
  onOpenArchived?: () => void;
}

function headerSlotLabel(id: SidebarHeaderItemId): string {
  switch (id) {
    case "search":
      return t("shell.sidebar.itemSearch");
    case "newWorkspace":
      return t("shell.sidebar.itemNewWorkspace");
    case "hostFilter":
      return t("shell.sidebar.itemHostFilter");
    case "sort":
      return t("shell.sidebar.itemSort");
  }
}

function footerSlotLabel(id: SidebarFooterItemId): string {
  switch (id) {
    case "usage":
      return t("usage.sidebar.title");
    case "settings":
      return t("shell.sidebar.itemSettings");
    case "gallery":
      return t("shell.sidebar.itemGallery");
    case "connectionStatus":
      return t("shell.sidebar.itemConnectionStatus");
  }
}

function isHeaderDragPayload(val: unknown): val is { slot: "header"; id: SidebarHeaderItemId } {
  return (
    typeof val === "object" &&
    val !== null &&
    "slot" in val &&
    (val as { slot?: unknown }).slot === "header" &&
    "id" in val &&
    typeof (val as { id?: unknown }).id === "string"
  );
}

function isFooterDragPayload(val: unknown): val is { slot: "footer"; id: SidebarFooterItemId } {
  return (
    typeof val === "object" &&
    val !== null &&
    "slot" in val &&
    (val as { slot?: unknown }).slot === "footer" &&
    "id" in val &&
    typeof (val as { id?: unknown }).id === "string"
  );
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
            class="size-4 items-center justify-center"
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
                    ? "size-2 rounded-full bg-success"
                    : effective === "pending"
                      ? "size-2 rounded-full bg-warning"
                      : "size-2 rounded-full border border-border bg-muted"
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
 * Configurable cross-platform Sidebar wired to real `HostRuntime` / `HostApi`
 * read-only mirror state. Implements:
 * - Header/Footer drag reorder (`dragValue`/`onDrop`) & visibility toggles
 * - 3-way **Host badge** gate (`multipleHostsVisible && globalShowHost && perHostBadgeMode !== "hidden"`)
 * - Single **Service** health slot placeholder per workspace row
 * - **Last prompt** sorting (`lastUserMessageAt` desc, fallback `updatedAt`)
 * - Independent per-Host label color resolution via `mergedWorkspaceLabels()`
 */
export function Sidebar(props: SidebarProps): JSX.Element {
  const configOpen = signal(false);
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

  const connectedCount = () =>
    hosts().filter((h) => h.state === "connected").length;

  const renderHeaderSlot = (id: SidebarHeaderItemId): JSX.Element => {
    switch (id) {
      case "search":
        return (
          <Input
            testID="sidebar-search-input"
            size="sm"
            value={sidebarSearch()}
            placeholder={t("shell.sidebar.searchPlaceholder")}
            accessibilityLabel={t("shell.sidebar.searchPlaceholder")}
            onChange={({ value }) => setSidebarSearch(value)}
          />
        );
      case "newWorkspace":
        return (
          <Button
            testID="sidebar-new-workspace-btn"
            variant="primary"
            size="sm"
            onPress={() => {
              if (props.onNewWorkspace) {
                props.onNewWorkspace();
              } else {
                void commandBus.execute(COMMAND_IDS.workspaceNew, "button");
              }
            }}
          >
            {t("shell.sidebar.newWorkspace")}
          </Button>
        );
      case "hostFilter": {
        const options = () => [
          { value: "__all__", title: t("shell.sidebar.hostFilterAll") },
          ...hosts().map((h) => ({ value: h.hostId, title: h.label })),
        ];
        return (
          <Select
            testID="sidebar-host-filter"
            size="sm"
            value={hostFilter() ?? "__all__"}
            items={options()}
            accessibilityLabel={t("shell.sidebar.hostFilterLabel")}
            onChange={({ value }) =>
              setHostFilter(!value || value === "__all__" ? null : value)
            }
          />
        );
      }
      case "sort":
        return (
          <Select
            testID="sidebar-sort-select"
            size="sm"
            value={sidebarSortMode()}
            accessibilityLabel={t("shell.sidebar.sortLabel")}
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
        );
    }
  };

  const renderFooterSlot = (id: SidebarFooterItemId): JSX.Element => {
    switch (id) {
      case "usage":
        return <UsageSidebarItem />;
      case "settings":
        return (
          <Button
            testID="sidebar-footer-settings"
            variant="ghost"
            size="sm"
            class="justify-start"
            onPress={() => void commandBus.execute(COMMAND_IDS.navSettings, "button")}
          >
            <View class="flex-row items-center gap-1.5">
              <Icon name="settings" size="sm" tone="muted-foreground" />
              <Text class="text-xs font-medium text-foreground">
                {t("shell.sidebar.itemSettings")}
              </Text>
            </View>
          </Button>
        );
      case "gallery":
        return (
          <Button
            testID="sidebar-footer-gallery"
            variant="ghost"
            size="sm"
            class="justify-start"
            onPress={() => void commandBus.execute(COMMAND_IDS.navGallery, "button")}
          >
            <View class="flex-row items-center gap-1.5">
              <Icon name="sparkles" size="sm" tone="muted-foreground" />
              <Text class="text-xs font-medium text-foreground">
                {t("shell.sidebar.itemGallery")}
              </Text>
            </View>
          </Button>
        );
      case "connectionStatus":
        return (
          <View
            testID="sidebar-footer-status"
            class="flex-row items-center justify-between gap-2 px-1 py-0.5"
          >
            <StatusPill
              size="sm"
              dot
              tone={connectedCount() > 0 ? "success" : "muted"}
            >
              {connectedCount() > 0
                ? t("shell.sidebar.connected")
                : t("shell.sidebar.disconnected")}
            </StatusPill>
            <Text class="text-xs text-muted-foreground tabular-nums">
              {`${connectedCount()}/${hosts().length}`}
            </Text>
          </View>
        );
    }
  };

  const renderConfigurePopover = (): JSX.Element => (
    <Popover
      testID="sidebar-config-popover"
      open={configOpen()}
      placement="bottom"
      align="end"
      onOpenChange={({ open }) => configOpen.set(open)}
      trigger={
        <Button
          testID="sidebar-configure-btn"
          size="sm"
          variant="ghost"
          hasPopup
          expanded={configOpen()}
          accessibilityLabel={t("shell.sidebar.configure")}
        >
          <Icon name="settings" size="sm" tone="muted-foreground" />
        </Button>
      }
    >
      <View class="w-64 gap-3 p-2">
        <Text class="text-xs font-semibold text-foreground">
          {t("shell.sidebar.configure")}
        </Text>

        <View class="gap-1.5">
          <Switch
            testID="sidebar-global-host-badge-switch"
            size="sm"
            checked={showHostBadges()}
            onChange={({ checked }) => setShowHostBadges(checked)}
          >
            {t("shell.sidebar.hostBadgeGlobal")}
          </Switch>
          {() =>
            hosts().map((host) => (
              <View class="flex-row items-center justify-between gap-2">
                <Text class="min-w-0 flex-1 text-xs text-muted-foreground">
                  {host.label}
                </Text>
                <Select
                  testID={`sidebar-host-badge-mode-${host.hostId}`}
                  size="sm"
                  value={getHostBadgeMode(host.hostId)}
                  accessibilityLabel={`${host.label} ${t("shell.sidebar.hostBadgeMode")}`}
                  items={[
                    { value: "name", title: t("shell.sidebar.hostBadgeName") },
                    { value: "icon", title: t("shell.sidebar.hostBadgeIcon") },
                    { value: "hidden", title: t("shell.sidebar.hostBadgeHidden") },
                  ]}
                  onChange={({ value }) => {
                    if (value === "name" || value === "icon" || value === "hidden") {
                      setHostBadgeMode(host.hostId, value as HostBadgeMode);
                    }
                  }}
                />
              </View>
            ))
          }
        </View>

        <Separator />

        <View class="gap-1">
          <Text class="text-xs font-medium text-muted-foreground">
            {t("shell.sidebar.headerSection")}
          </Text>
          {() =>
            sidebarHeaderItems().map((item, idx) => (
              <View
                testID={`sidebar-config-header-${item.id}`}
                dragValue={{ slot: "header", id: item.id }}
                canDrop={isHeaderDragPayload}
                onDrop={({ value }) => {
                  if (isHeaderDragPayload(value)) {
                    moveSidebarHeaderItem(value.id, item.id);
                  }
                }}
                class="flex-row items-center justify-between gap-1 rounded-(--radius) border border-border bg-card px-2 py-1"
              >
                <Text class="flex-1 text-xs text-foreground">{headerSlotLabel(item.id)}</Text>
                <IconButton
                  testID={`sidebar-config-header-up-${item.id}`}
                  icon="arrow-up"
                  size="sm"
                  variant="ghost"
                  disabled={idx === 0}
                  accessibilityLabel={`${headerSlotLabel(item.id)} ${t("shell.sidebar.moveUp")}`}
                  onPress={() => shiftSidebarHeaderItem(item.id, -1)}
                />
                <IconButton
                  testID={`sidebar-config-header-down-${item.id}`}
                  icon="arrow-down"
                  size="sm"
                  variant="ghost"
                  disabled={idx === sidebarHeaderItems().length - 1}
                  accessibilityLabel={`${headerSlotLabel(item.id)} ${t("shell.sidebar.moveDown")}`}
                  onPress={() => shiftSidebarHeaderItem(item.id, 1)}
                />
                <IconButton
                  testID={`sidebar-config-header-vis-${item.id}`}
                  icon={item.visible ? "eye" : "eye-off"}
                  size="sm"
                  variant="ghost"
                  accessibilityLabel={`${headerSlotLabel(item.id)} ${item.visible ? t("shell.sidebar.hideItem") : t("shell.sidebar.showItem")}`}
                  onPress={() => setSidebarHeaderItemVisible(item.id, !item.visible)}
                />
              </View>
            ))
          }
        </View>

        <View class="gap-1">
          <Text class="text-xs font-medium text-muted-foreground">
            {t("shell.sidebar.footerSection")}
          </Text>
          {() =>
            sidebarFooterItems().map((item, idx) => (
              <View
                testID={`sidebar-config-footer-${item.id}`}
                dragValue={{ slot: "footer", id: item.id }}
                canDrop={isFooterDragPayload}
                onDrop={({ value }) => {
                  if (isFooterDragPayload(value)) {
                    moveSidebarFooterItem(value.id, item.id);
                  }
                }}
                class="flex-row items-center justify-between gap-1 rounded-(--radius) border border-border bg-card px-2 py-1"
              >
                <Text class="flex-1 text-xs text-foreground">{footerSlotLabel(item.id)}</Text>
                <IconButton
                  testID={`sidebar-config-footer-up-${item.id}`}
                  icon="arrow-up"
                  size="sm"
                  variant="ghost"
                  disabled={idx === 0}
                  accessibilityLabel={`${footerSlotLabel(item.id)} ${t("shell.sidebar.moveUp")}`}
                  onPress={() => shiftSidebarFooterItem(item.id, -1)}
                />
                <IconButton
                  testID={`sidebar-config-footer-down-${item.id}`}
                  icon="arrow-down"
                  size="sm"
                  variant="ghost"
                  disabled={idx === sidebarFooterItems().length - 1}
                  accessibilityLabel={`${footerSlotLabel(item.id)} ${t("shell.sidebar.moveDown")}`}
                  onPress={() => shiftSidebarFooterItem(item.id, 1)}
                />
                <IconButton
                  testID={`sidebar-config-footer-vis-${item.id}`}
                  icon={item.visible ? "eye" : "eye-off"}
                  size="sm"
                  variant="ghost"
                  accessibilityLabel={`${footerSlotLabel(item.id)} ${item.visible ? t("shell.sidebar.hideItem") : t("shell.sidebar.showItem")}`}
                  onPress={() => setSidebarFooterItemVisible(item.id, !item.visible)}
                />
              </View>
            ))
          }
        </View>
      </View>
    </Popover>
  );

  const renderWorkspaceRow = (ws: () => DirectoryWorkspaceView): JSX.Element => {
    const badgeMode = () =>
      resolveHostBadgeMode(
        visibleHostCount(),
        showHostBadges(),
        getHostBadgeMode(ws().hostId),
      );
    const resolvedLabels = () =>
      resolveLabelsForWorkspace(
        ws().hostId,
        ws().labels,
        mergedLabelsMirror(),
      );
    const title = () => ws().title ?? ws().displayName;
    const rowId = () => `sidebar-ws-${ws().hostId}-${ws().workspaceId}`;

    return (
      <ContextMenu
        testID={`${rowId()}-menu`}
        trigger={
          <View class="px-1.5 py-0.5">
            <ListItem
              testID={rowId()}
              title={title()}
              description={ws().cwd}
              leading={
                <WorkspaceServiceSlot
                  rowId={rowId()}
                  hostId={ws().hostId}
                  workspaceId={ws().workspaceId}
                  fallbackHealth={ws().serviceHealth}
                />
              }
              trailing={
                <View class="flex-row items-center gap-1">
                  {() => {
                    const pluginBadge = resolveWorkspaceRowPluginBadge({
                      hostId: ws().hostId,
                      workspaceId: ws().workspaceId,
                      cwd: ws().cwd,
                      labels: ws().labels,
                    });
                    if (!pluginBadge) return null;
                    return (
                      <Badge
                        testID={`${rowId()}-plugin-badge`}
                        variant={
                          pluginBadge.tone === "destructive"
                            ? "destructive"
                            : pluginBadge.tone === "muted"
                              ? "outline"
                              : "secondary"
                        }
                        size="sm"
                      >
                        {pluginBadge.label}
                      </Badge>
                    );
                  }}
                  {() =>
                    ws().subagentCount && ws().subagentCount! > 0 ? (
                      <Badge
                        testID={`${rowId()}-subagent-count`}
                        variant="secondary"
                        size="sm"
                      >
                        {t("hosts.subagentCount", { count: ws().subagentCount! })}
                      </Badge>
                    ) : null
                  }
                  {() =>
                    badgeMode() === "name" ? (
                      <Badge testID={`${rowId()}-host-badge`} variant="outline" size="sm">
                        {ws().hostLabel}
                      </Badge>
                    ) : badgeMode() === "icon" ? (
                      <View
                        testID={`${rowId()}-host-badge-icon`}
                        accessibilityLabel={ws().hostLabel}
                        class="size-5 items-center justify-center rounded-(--radius) border border-border bg-muted"
                      >
                        <Icon name="globe" size="sm" tone="muted-foreground" />
                      </View>
                    ) : null
                  }
                </View>
              }
              onPress={() => props.onOpenWorkspace(ws())}
            />
            {() =>
              resolvedLabels().length > 0 ? (
                <View class="flex-row flex-wrap gap-1 px-8 pb-1">
                  {resolvedLabels().map((lbl) => (
                    <LabelChip
                      testID={`${rowId()}-label-${lbl.name}`}
                      name={lbl.name}
                      color={lbl.color}
                      hostId={lbl.hostId}
                    />
                  ))}
                </View>
              ) : null
            }
          </View>
        }
      >
        <MenuItem
          icon="folder"
          onSelect={() => {
            props.onOpenWorkspace(ws());
          }}
        >
          {t("shell.sidebar.contextOpen")}
        </MenuItem>
        {isMultiWindowSupported() ? (
          <MenuItem
            icon="external-link"
            onSelect={() => {
              const current = ws();
              if (props.onOpenWorkspaceInNewWindow) {
                props.onOpenWorkspaceInNewWindow(current);
              } else {
                void commandBus.execute(COMMAND_IDS.windowOpenRoute, "contextMenu", {
                  kind: "workspace",
                  hostId: current.hostId,
                  workspaceId: current.workspaceId,
                });
              }
            }}
          >
            {t("shell.sidebar.contextOpenNewWindow")}
          </MenuItem>
        ) : null}
        <MenuItem
          icon="copy"
          onSelect={() => {
            props.onCopyWorkspaceLink?.(ws());
          }}
        >
          {t("shell.sidebar.contextCopyLink")}
        </MenuItem>
        <MenuSeparator />
        <MenuItem
          destructive
          icon="trash"
          onSelect={() => {
            props.onArchiveWorkspace?.(ws());
          }}
        >
          {t("shell.sidebar.contextArchive")}
        </MenuItem>
      </ContextMenu>
    );
  };

  const renderSidebarPluginSlot = (
    slot: "header" | "view" | "footer",
    testID: string,
    containerClass: string,
  ): JSX.Element => (
    <>
      {() => {
        const entries = dedupedSidebarEntries(slot);
        if (entries.length === 0) return null;
        const rendered = entries
          .map((entry) => {
            try {
              return entry.contribution.render({
                pluginId: entry.pluginId,
                hostIds: entry.hostIds,
                activeHostId: activeHostForPlugin(entry.pluginId),
                t: (k, p) => translatePlugin(entry.pluginId, k, p),
              });
            } catch {
              // Isolate throwing plugin sidebar contributions so Sidebar stays healthy.
              return null;
            }
          })
          .filter((node): node is JSX.Element => node !== null && node !== undefined);
        if (rendered.length === 0) return null;
        return (
          <View testID={testID} class={containerClass}>
            {rendered}
          </View>
        );
      }}
    </>
  );

  return (
    <View testID="sidebar-panel" class="flex-1 bg-sidebar text-sidebar-foreground">
      <View class="gap-2 border-b border-sidebar-border px-2.5 py-2">
        <View class="flex-row items-center justify-between gap-2">
          <Text role="header" class="text-xs font-semibold text-sidebar-foreground">
            {t("shell.sidebar.title")}
          </Text>
          <View class="flex-row items-center gap-1">
            {props.onOpenArchived ? (
              <Button
                testID="sidebar-archived-btn"
                variant="ghost"
                size="sm"
                accessibilityLabel={t("shell.archive.dialogTitle")}
                onPress={() => props.onOpenArchived?.()}
              >
                {t("shell.archive.buttonLabel")}
              </Button>
            ) : null}
            {props.onAddProject ? (
              <IconButton
                testID="sidebar-add-project-btn"
                icon="plus"
                size="sm"
                variant="ghost"
                accessibilityLabel={t("composerDeep.addProjectButton")}
                onPress={() => props.onAddProject?.()}
              />
            ) : null}
            {renderConfigurePopover()}
          </View>
        </View>

        <View testID="sidebar-header-slots" class="gap-1.5">
          {() =>
            sidebarHeaderItems()
              .filter((item) => item.visible)
              .map((item) => (
                <View
                  testID={`sidebar-header-slot-${item.id}`}
                  dragValue={{ slot: "header", id: item.id }}
                  canDrop={isHeaderDragPayload}
                  onDrop={({ value }) => {
                    if (isHeaderDragPayload(value)) {
                      moveSidebarHeaderItem(value.id, item.id);
                    }
                  }}
                >
                  {renderHeaderSlot(item.id)}
                </View>
              ))
          }
          {renderSidebarPluginSlot("header", "sidebar-plugin-header-slots", "gap-1")}
        </View>
      </View>

      <View class="min-h-0 flex-1">
        {() => {
          const rows = filteredWorkspaces();
          if (directoryLoading() && rows.length === 0) {
            return (
              <View class="flex-1 items-center justify-center p-4">
                <Spinner accessibilityLabel={t("ui.loading")} />
              </View>
            );
          }
          if (rows.length === 0) {
            return (
              <View class="flex-1 items-center justify-center p-3">
                <Empty
                  icon="folder"
                  title={
                    hosts().length === 0
                      ? t("shell.sidebar.emptyHosts")
                      : t("shell.sidebar.emptyWorkspaces")
                  }
                  description={t("shell.sidebar.emptyWorkspacesDesc")}
                  action={
                    <Button
                      variant="outline"
                      size="sm"
                      onPress={() => void commandBus.execute(COMMAND_IDS.navSettings, "button")}
                    >
                      {t("shell.sidebar.connectDaemon")}
                    </Button>
                  }
                />
              </View>
            );
          }
          return (
            <List
              testID="sidebar-workspace-list"
              each={rows}
              keyExtractor={(item: DirectoryWorkspaceView) => `${item.hostId}:${item.workspaceId}`}
              class="flex-1"
            >
              {(item) => renderWorkspaceRow(item)}
            </List>
          );
        }}
      </View>

      {renderSidebarPluginSlot(
        "view",
        "sidebar-plugin-views",
        "gap-1 border-t border-sidebar-border px-2 py-1.5",
      )}

      <View class="border-t border-sidebar-border px-2 pt-2">
        <Button
          testID="sidebar-schedules-btn"
          variant="ghost"
          size="sm"
          class="w-full justify-start"
          onPress={() => void commandBus.execute(COMMAND_IDS.navSchedules, "button")}
        >
          <View class="flex-row items-center gap-1.5">
            <Icon name="sparkles" size="sm" tone="muted-foreground" />
            <Text class="text-xs font-medium text-foreground">
              {t("schedules.navLabel")}
            </Text>
          </View>
        </Button>
      </View>

      <View
        testID="sidebar-footer-slots"
        class="gap-1 border-t border-sidebar-border px-2 py-2"
      >
        {() =>
          sidebarFooterItems()
            .filter((item) => item.visible)
            .map((item) => (
              <View
                testID={`sidebar-footer-slot-${item.id}`}
                dragValue={{ slot: "footer", id: item.id }}
                canDrop={isFooterDragPayload}
                onDrop={({ value }) => {
                  if (isFooterDragPayload(value)) {
                    moveSidebarFooterItem(value.id, item.id);
                  }
                }}
              >
                {renderFooterSlot(item.id)}
              </View>
            ))
        }
        {renderSidebarPluginSlot("footer", "sidebar-plugin-footer-slots", "gap-1 pt-0.5")}
      </View>
    </View>
  );
}

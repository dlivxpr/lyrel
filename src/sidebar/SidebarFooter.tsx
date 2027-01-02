import { signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { HostRuntime } from "lyrel-native";
import { COMMAND_IDS, commandBus } from "../actions";
import { WorktreeSetupCallout } from "../components/WorktreeSetupCallout";
import { reopenOnboarding } from "../onboarding";
import {
  activeHostForPlugin,
  dedupedSidebarEntries,
  getActivePluginSidebarView,
  selectDefaultSidebarView,
  selectPluginSidebarView,
  translatePlugin,
} from "../plugins";
import { navigate } from "../router";
import {
  clearWorkspaceSelection,
  selectedWorkspaceIds,
  sidebarWidth,
} from "../store";
import {
  hostsMirror,
  refreshDirectoryMirror,
  workspacesMirror,
  type DirectoryWorkspaceView,
} from "../store/workspace_catalog_store";
import {
  Button,
  Icon,
  IconButton,
  Input,
  Menu,
  MenuItem,
  MenuSeparator,
  Popover,
  Separator,
  Tooltip,
} from "../ui";
import { UsageSidebarItem } from "../usage";

export interface SidebarFooterProps {
  activeWorkspace?: () => DirectoryWorkspaceView | null;
  onAddProject?: () => void;
  onOpenArchived?: () => void;
  onArchiveWorkspace?: (ws: DirectoryWorkspaceView) => void;
}

/**
 * Sidebar footer stack: plugin view switchers, bulk selection bar, worktree
 * setup callout, usage summary, plugin footer items, and bottom action bar
 * with multi-host switcher popover.
 */
export function SidebarFooter(props: SidebarFooterProps): JSX.Element {
  const hostsPopoverOpen = signal(false);
  const hostSearchQuery = signal("");
  const connectingHostId = signal<string | null>(null);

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
    <>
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

      {props.activeWorkspace ? (
        <WorktreeSetupCallout
          activeWorkspace={props.activeWorkspace}
          onOpenProjectSettings={() => navigate({ kind: "settings", section: "projects" })}
        />
      ) : null}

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
            <View tooltip={<Tooltip placement="top">{t("composerControls.addProjectButton")}</Tooltip>}>
              <IconButton
                testID="sidebar-add-project-btn"
                icon="folder-plus"
                size="sm"
                variant="ghost"
                accessibilityLabel={t("composerControls.addProjectButton")}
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
                  hostsMirror().length > 4 ? (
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
                  const list = hostsMirror().filter(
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
    </>
  );
}

import { Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { COMMAND_IDS, commandBus, formatShortcutLabel } from "../../actions";
import {
  dedupedSidebarEntries,
  getActivePluginSidebarView,
  resolvePluginTitle,
  selectDefaultSidebarView,
  selectPluginSidebarView,
  translatePlugin,
} from "../../plugins";
import {
  setShowHostBadges,
  setSidebarFooterItemVisible,
  setSidebarGroupMode,
  setSidebarHeaderItemVisible,
  setSidebarSortMode,
  setSidebarTitleSource,
  shiftSidebarFooterItem,
  shiftSidebarHeaderItem,
  showHostBadges,
  sidebarFooterItems,
  sidebarGroupMode,
  sidebarHeaderItems,
  sidebarSortMode,
  sidebarTitleSource,
  type SidebarGroupMode,
  type SidebarSortMode,
  type SidebarTitleSource,
} from "../../store";
import {
  Icon,
  IconButton,
  Select,
  SettingsCard,
  SettingsRow,
  SettingsSection,
  SettingsSwitch,
  Switch,
  type IconName,
} from "../../ui";
import { Shortcut } from "../../ui/data";
import { setUsageSidebarVisible } from "../../usage";

const SIDEBAR_ITEM_META: Readonly<
  Record<string, { readonly labelKey: string; readonly icon: IconName; readonly commandId: string | null }>
> = {
  search: {
    labelKey: "shell.sidebar.itemSearch",
    icon: "search",
    commandId: COMMAND_IDS.commandCenterOpen,
  },
  newWorkspace: {
    labelKey: "shell.sidebar.itemNewWorkspace",
    icon: "plus",
    commandId: COMMAND_IDS.workspaceNew,
  },
  hostFilter: {
    labelKey: "shell.sidebar.itemHostFilter",
    icon: "list-filter",
    commandId: null,
  },
  sort: {
    labelKey: "shell.sidebar.itemSort",
    icon: "arrow-down-up",
    commandId: null,
  },
  usage: {
    labelKey: "settingsNav.usage",
    icon: "circle-gauge",
    commandId: null,
  },
  settings: {
    labelKey: "shell.sidebar.itemSettings",
    icon: "settings",
    commandId: COMMAND_IDS.navSettings,
  },
  connectionStatus: {
    labelKey: "shell.sidebar.itemConnectionStatus",
    icon: "activity",
    commandId: null,
  },
};

export function SidebarSettingsSection(): JSX.Element {
  return (
    <View class="gap-6">
      <SettingsSection
        testID="sidebar-nav-section-view"
        title={t("settings.appearance.sidebar.view.title")}
      >
        <SettingsCard>
          <SettingsRow
            label={t("settings.appearance.sidebar.view.label")}
            control={() => {
              const views = dedupedSidebarEntries("view");
              const active = getActivePluginSidebarView();
              const currentValue = active
                ? `${active.pluginId}::${active.viewId}`
                : "__default__";
              const items = [
                {
                  value: "__default__",
                  title: t("settings.appearance.sidebar.view.default"),
                },
                ...views.map((entry) => ({
                  value: `${entry.pluginId}::${entry.id}`,
                  title: resolvePluginTitle(
                    entry.contribution.title,
                    {
                      hostIds: entry.hostIds,
                      t: (k, p) => translatePlugin(entry.pluginId, k, p),
                    },
                    entry.id,
                  ),
                })),
              ];
              return (
                <Select
                  testID="settings-sidebar-view-select"
                  size="sm"
                  presentation="auto"
                  value={
                    items.some((it) => it.value === currentValue)
                      ? currentValue
                      : "__default__"
                  }
                  accessibilityLabel={t("settings.appearance.sidebar.view.label")}
                  items={items}
                  onChange={({ value }) => {
                    if (!value || value === "__default__") {
                      selectDefaultSidebarView();
                      return;
                    }
                    const sep = value.indexOf("::");
                    if (sep > 0) {
                      selectPluginSidebarView(value.slice(0, sep), value.slice(sep + 2));
                    }
                  }}
                />
              );
            }}
          />
          {() => {
            const active = getActivePluginSidebarView();
            const views = dedupedSidebarEntries("view");
            const valid =
              !active ||
              views.some((v) => v.pluginId === active.pluginId && v.id === active.viewId);
            if (valid) return null;
            return (
              <Text
                testID="settings-sidebar-view-unavailable"
                class="px-3.5 pb-2.5 text-xs text-muted-foreground"
              >
                {t("settings.appearance.sidebar.view.unavailable")}
              </Text>
            );
          }}
        </SettingsCard>
      </SettingsSection>

      <SettingsSection title={t("settingsNav.sidebar")}>
        <SettingsCard>
          <SettingsRow
            label={t("shell.sidebar.itemSort")}
            description={t("settingsSidebar.sortDesc")}
            control={
              <Select
                testID="settings-sidebar-sort-select"
                size="sm"
                presentation="auto"
                value={sidebarSortMode()}
                accessibilityLabel={t("shell.sidebar.itemSort")}
                items={[
                  { value: "lastPrompt", title: t("shell.sidebar.sortLastPrompt") },
                  { value: "updatedAt", title: t("shell.sidebar.sortUpdated") },
                  { value: "created", title: t("shell.sidebar.sortCreated") },
                  { value: "status", title: t("shell.sidebar.sortStatus") },
                  { value: "statusChange", title: t("shell.sidebar.sortStatusChange") },
                  { value: "manual", title: t("shell.sidebar.sortManual") },
                ]}
                onChange={({ value }) => {
                  if (
                    value === "lastPrompt" ||
                    value === "updatedAt" ||
                    value === "created" ||
                    value === "status" ||
                    value === "statusChange" ||
                    value === "manual"
                  ) {
                    setSidebarSortMode(value as SidebarSortMode);
                  }
                }}
              />
            }
          />
          <SettingsRow
            label={t("shell.sidebar.groupWorkspaces")}
            control={
              <Select
                testID="settings-sidebar-group-select"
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
                  if (value === "project" || value === "status" || value === "none") {
                    setSidebarGroupMode(value as SidebarGroupMode);
                  }
                }}
              />
            }
          />
          <SettingsRow
            label={t("shell.sidebar.titleSource")}
            control={
              <Select
                testID="settings-sidebar-title-source-select"
                size="sm"
                presentation="auto"
                value={sidebarTitleSource()}
                accessibilityLabel={t("shell.sidebar.titleSource")}
                items={[
                  { value: "title", title: t("shell.sidebar.titleSources.title") },
                  { value: "branch", title: t("shell.sidebar.titleSources.branch") },
                ]}
                onChange={({ value }) => {
                  if (value === "title" || value === "branch") {
                    setSidebarTitleSource(value as SidebarTitleSource);
                  }
                }}
              />
            }
          />
          <SettingsSwitch
            testID="settings-sidebar-host-badges-switch"
            label={t("shell.sidebar.showHostBadges")}
            description={t("settingsSidebar.hostBadgesDesc")}
            checked={showHostBadges()}
            onChange={({ checked }) => setShowHostBadges(checked)}
          />
        </SettingsCard>
      </SettingsSection>

      <SettingsSection
        testID="sidebar-nav-section-header"
        title={t("settings.appearance.sidebar.header.title")}
        info={t("settings.appearance.sidebar.header.description")}
      >
        <SettingsCard>
          {() => {
            const items = sidebarHeaderItems();
            return items.map((item, idx) => {
              const meta = SIDEBAR_ITEM_META[item.id];
              const label = meta ? t(meta.labelKey as Parameters<typeof t>[0]) : item.id;
              const def = meta?.commandId ? commandBus.getCommand(meta.commandId) : undefined;
              const chord = def
                ? formatShortcutLabel(commandBus.effectiveShortcut(def))
                : undefined;
              return (
                <SettingsRow
                  testID={`sidebar-nav-header-${item.id}`}
                  leading={
                    <Icon
                      name={meta?.icon ?? "list"}
                      size="sm"
                      tone="muted-foreground"
                    />
                  }
                  label={label}
                  labelAccessory={chord ? <Shortcut chord={chord} /> : undefined}
                  control={
                    <View class="flex-row items-center gap-1">
                      <IconButton
                        icon="arrow-up"
                        size="sm"
                        variant="ghost"
                        disabled={idx === 0}
                        accessibilityLabel={t("settings.appearance.sidebar.moveUp")}
                        onPress={() => shiftSidebarHeaderItem(item.id, -1)}
                      />
                      <IconButton
                        icon="arrow-down"
                        size="sm"
                        variant="ghost"
                        disabled={idx === items.length - 1}
                        accessibilityLabel={t("settings.appearance.sidebar.moveDown")}
                        onPress={() => shiftSidebarHeaderItem(item.id, 1)}
                      />
                      <Switch
                        checked={item.visible}
                        accessibilityLabel={label}
                        onChange={({ checked }) => setSidebarHeaderItemVisible(item.id, checked)}
                      />
                    </View>
                  }
                />
              );
            });
          }}
        </SettingsCard>
      </SettingsSection>

      <SettingsSection
        testID="sidebar-nav-section-footer"
        title={t("settings.appearance.sidebar.footer.title")}
        info={t("settings.appearance.sidebar.footer.description")}
      >
        <SettingsCard>
          {() => {
            const items = sidebarFooterItems().filter((item) => item.id !== "gallery");
            return items.map((item, idx) => {
              const meta = SIDEBAR_ITEM_META[item.id];
              const label = meta ? t(meta.labelKey as Parameters<typeof t>[0]) : item.id;
              const def = meta?.commandId ? commandBus.getCommand(meta.commandId) : undefined;
              const chord = def
                ? formatShortcutLabel(commandBus.effectiveShortcut(def))
                : undefined;
              return (
                <SettingsRow
                  testID={`sidebar-nav-footer-${item.id}`}
                  leading={
                    <Icon
                      name={meta?.icon ?? "list"}
                      size="sm"
                      tone="muted-foreground"
                    />
                  }
                  label={label}
                  labelAccessory={chord ? <Shortcut chord={chord} /> : undefined}
                  control={
                    <View class="flex-row items-center gap-1">
                      <IconButton
                        icon="arrow-up"
                        size="sm"
                        variant="ghost"
                        disabled={idx === 0}
                        accessibilityLabel={t("settings.appearance.sidebar.moveUp")}
                        onPress={() => shiftSidebarFooterItem(item.id, -1)}
                      />
                      <IconButton
                        icon="arrow-down"
                        size="sm"
                        variant="ghost"
                        disabled={idx === items.length - 1}
                        accessibilityLabel={t("settings.appearance.sidebar.moveDown")}
                        onPress={() => shiftSidebarFooterItem(item.id, 1)}
                      />
                      <Switch
                        checked={item.visible}
                        accessibilityLabel={label}
                        onChange={({ checked }) => {
                          setSidebarFooterItemVisible(item.id, checked);
                          if (item.id === "usage") {
                            setUsageSidebarVisible(checked);
                          }
                        }}
                      />
                    </View>
                  }
                />
              );
            });
          }}
        </SettingsCard>
      </SettingsSection>
    </View>
  );
}

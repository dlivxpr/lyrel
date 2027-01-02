import { Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import {
  hostFilter,
  setHostFilter,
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
} from "../store";
import {
  hostsMirror,
  mergedLabelsMirror,
  projectsMirror,
} from "../store/workspace_catalog_store";
import {
  Button,
  Icon,
  Input,
  Menu,
  MenuItem,
  Popover,
  Select,
  Separator,
  Submenu,
  Switch,
} from "../ui";
import { META_ROWS } from "./sidebar_row_projection";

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

export interface SidebarDisplayPreferencesMenuProps {
  open: () => boolean;
  onOpenChange: (open: boolean) => void;
  activeFiltersCount: () => number;
  onOpenLabelManager: () => void;
}

/**
 * Display preferences popover controlling Sidebar search, grouping, sorting,
 * row metadata visibility, host/project/label filters, and background visibility.
 */
export function SidebarDisplayPreferencesMenu(
  props: SidebarDisplayPreferencesMenuProps,
): JSX.Element {
  return (
    <Popover
      testID="sidebar-configure-btn"
      open={props.open()}
      onOpenChange={({ open }) => props.onOpenChange(open)}
      placement="right"
      align="start"
      trigger={
        <View
          accessibilityLabel={t("shell.sidebar.displayPrefs")}
          class={`relative size-7 items-center justify-center rounded-md hover:bg-sidebar-accent/70 ${
            props.open() ? "bg-sidebar-accent" : ""
          }`}
        >
          <Icon name="settings-2" size="sm" tone="muted-foreground" />
          {() =>
            props.activeFiltersCount() > 0 ? (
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
          const allHosts = hostsMirror();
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
            props.onOpenChange(false);
            props.onOpenLabelManager();
          }}
        >
          {t("shell.sidebar.manageLabels")}
        </Button>
      </View>
    </Popover>
  );
}

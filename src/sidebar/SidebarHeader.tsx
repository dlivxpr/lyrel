import { Text, View, type JSX } from "nsh";
import { isAvailable as desktopAvailable } from "nsh/desktop";
import { t } from "nsh/i18n";
import { COMMAND_IDS, commandBus } from "../actions";
import {
  activeHostForPlugin,
  dedupedSidebarEntries,
  translatePlugin,
} from "../plugins";
import { IconButton, Tooltip, WindowDragBar } from "../ui";

export interface SidebarHeaderProps {
  onToggleSidebar?: () => void;
  onNewWorkspace?: (projectId?: string | null) => void;
}

/**
 * Top 36pt Sidebar drag bar (`[PanelLeft]`, `[Search]`, `[Plus]`) plus the
 * plugin sidebar header items slot.
 */
export function SidebarHeader(props: SidebarHeaderProps): JSX.Element {
  return (
    <>
      <WindowDragBar
        testID="sidebar-top-bar"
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
    </>
  );
}

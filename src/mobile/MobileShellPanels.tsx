import { fontScale, Scroll, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { COMMAND_IDS, commandBus } from "../actions";
import { SchedulesPage } from "../automation/schedules";
import { AgentSessionPane } from "../agent_session/AgentSessionPane";
import { MOBILE_INPUT_ACCESSORY_ID } from "../components/MobileInputAccessory";
import { TerminalPane } from "../components/TerminalPane";
import { ExplorerSidebar } from "../explorer";
import { PluginScreenHost } from "../plugins";
import { currentRoute, type AppRoute } from "../router";
import {
  listPersistentDockPanelIds,
  mobileSheets,
  mobileSheetTabCount,
  navigateMobile,
  pushMobileSheet,
  pushMobileSheetTab,
  setMobilePanel,
} from "../store";
import { findWorkspaceByIds, hostsMirror } from "../store/workspace_catalog_store";
import {
  Badge,
  Button,
  currentDensity,
  Input,
  scaledMinRowHeight,
  Separator,
  Surface,
} from "../ui";

export interface MobileInfoPanelProps {
  testID?: string;
}

export function MobileInfoPanel(props: MobileInfoPanelProps): JSX.Element {
  const rowHeight = () =>
    scaledMinRowHeight(currentDensity().minTouchTarget, fontScale());

  return (
    <Scroll testID={props.testID ?? "mobile-panel-info"} class="flex-1 bg-background">
      <View class="gap-4 p-4">
        <View class="gap-1">
          <Text role="header" class="text-lg font-semibold text-foreground">
            {t("mobile.info.title")}
          </Text>
          <Text class="text-base text-muted-foreground">
            {t("mobile.info.subtitle")}
          </Text>
        </View>

        {() => {
          const r = currentRoute();
          const ws =
            r.kind === "workspace" || r.kind === "agent" || r.kind === "terminal"
              ? (r.workspaceId ? findWorkspaceByIds(r.hostId, r.workspaceId) : undefined)
              : undefined;
          const host = ws
            ? hostsMirror().find((h) => h.hostId === ws.hostId)
            : undefined;
          if (!ws) return null;
          return (
            <View class="min-h-80 overflow-hidden rounded-(--radius) border border-border">
              <ExplorerSidebar
                testID="mobile-explorer-sidebar"
                hostId={ws.hostId}
                serverId={host?.serverId ?? ws.hostId}
                workspaceId={ws.workspaceId}
                cwd={ws.cwd}
                mode="mobile"
                onOpenFile={({ path }) => {
                  const name = path.split("/").pop() ?? path;
                  pushMobileSheetTab({
                    id: `explorer-file-${path.replace(/[^a-zA-Z0-9_-]/g, "_")}`,
                    target: {
                      kind: "filePreview",
                      path,
                      title: t("explorer.mobile.sheetFileTitle", { name }),
                    },
                  });
                }}
                onOpenDiff={({ path, section }) => {
                  const name = path.split("/").pop() ?? path;
                  pushMobileSheetTab({
                    id: `explorer-diff-${section}-${path.replace(/[^a-zA-Z0-9_-]/g, "_")}`,
                    target: {
                      kind: "filePreview",
                      path,
                      title: t("explorer.mobile.sheetDiffTitle", { name }),
                      snippet: section,
                    },
                  });
                }}
              />
            </View>
          );
        }}

        <Surface variant="card" class="gap-2 p-4">
          <View
            class="flex-row items-center justify-between gap-2"
            style={{ minHeight: rowHeight() }}
          >
            <Text
              testID="mobile-info-persistent-tabs-count"
              class="text-base text-foreground tabular-nums"
            >
              {t("mobile.info.persistentTabsCount", {
                count: listPersistentDockPanelIds().length,
              })}
            </Text>
          </View>
          <Separator />
          <View
            class="flex-row items-center justify-between gap-2"
            style={{ minHeight: rowHeight() }}
          >
            <Text
              testID="mobile-info-active-sheets-count"
              class="text-base text-foreground tabular-nums"
            >
              {t("mobile.info.activeSheetsCount", {
                count: mobileSheets().length,
              })}
            </Text>
          </View>
          <Separator />
          <View
            class="flex-row items-center justify-between gap-2"
            style={{ minHeight: rowHeight() }}
          >
            <Text
              testID="mobile-info-sheet-tabs-count"
              class="text-base text-foreground tabular-nums"
            >
              {t("mobile.info.sheetTabsCount", {
                count: mobileSheetTabCount(),
              })}
            </Text>
          </View>
        </Surface>

        <Surface variant="muted" class="gap-3 p-4">
          <Text class="text-base text-muted-foreground">
            {t("mobile.info.explorerPlaceholder")}
          </Text>
          <Button
            testID="mobile-open-details-sheet-btn"
            variant="outline"
            size="md"
            onPress={() =>
              pushMobileSheet({
                id: "details",
                title: t("mobile.sheet.detailsTitle"),
                description: t("mobile.sheet.detailsDesc"),
              })
            }
          >
            {t("mobile.info.openDetailsSheet")}
          </Button>
          <Button
            testID="mobile-open-subagent-sheet-tab-btn"
            variant="primary"
            size="md"
            onPress={() =>
              pushMobileSheetTab({
                id: "subagent-preview",
                target: {
                  kind: "subagent",
                  subagentId: "sub_preview_01",
                  title: t("mobile.sheet.subagentTitle"),
                  summary: t("mobile.sheet.subagentDesc"),
                },
              })
            }
          >
            {t("mobile.info.openSubagentSheetTab")}
          </Button>
          <Button
            testID="mobile-open-file-sheet-tab-btn"
            variant="secondary"
            size="md"
            onPress={() =>
              pushMobileSheetTab({
                id: "file-preview",
                target: {
                  kind: "filePreview",
                  path: "src/components/MobileShell.tsx",
                  title: t("mobile.sheet.filePreviewTitle"),
                  snippet: t("mobile.sheet.filePreviewDesc"),
                },
              })
            }
          >
            {t("mobile.info.openFileSheetTab")}
          </Button>
        </Surface>
      </View>
    </Scroll>
  );
}

export interface MobileWorkspaceBodyProps {
  renderSettings: () => JSX.Element;
  renderGallery: () => JSX.Element;
  quickDraft: () => string;
  onQuickDraftChange: (next: string) => void;
}

export function MobileWorkspaceBody(props: MobileWorkspaceBodyProps): JSX.Element {
  const rowHeight = () =>
    scaledMinRowHeight(currentDensity().minTouchTarget, fontScale());

  return (
    <View class="flex-1 bg-background">
      {() => {
        const route: AppRoute = currentRoute();
        if (route.kind === "gallery") {
          return props.renderGallery();
        }
        if (route.kind === "settings") {
          return props.renderSettings();
        }
        if (route.kind === "schedules") {
          return (
            <SchedulesPage
              onBack={() => {
                navigateMobile({ kind: "home" });
                setMobilePanel("workspace");
              }}
              onOpenHostSettings={() => {
                navigateMobile({ kind: "settings", section: "hosts" });
                setMobilePanel("workspace");
              }}
            />
          );
        }
        if (route.kind === "plugin") {
          return (
            <PluginScreenHost
              pluginId={route.pluginId}
              screenId={route.screenId}
              rawQuery={route.query}
            />
          );
        }
        if (route.kind === "terminal") {
          const ws = route.workspaceId
            ? findWorkspaceByIds(route.hostId, route.workspaceId)
            : undefined;
          return (
            <TerminalPane
              hostId={route.hostId}
              workspaceId={route.workspaceId}
              initialTerminalId={route.terminalId}
              cwd={ws?.cwd ?? "."}
              onClose={() => {
                if (route.workspaceId) {
                  navigateMobile({
                    kind: "workspace",
                    hostId: route.hostId,
                    workspaceId: route.workspaceId,
                  });
                } else {
                  navigateMobile({ kind: "home" });
                }
              }}
            />
          );
        }
        if (route.kind === "agent") {
          const ws = route.workspaceId
            ? findWorkspaceByIds(route.hostId, route.workspaceId)
            : undefined;
          return (
            <AgentSessionPane
              hostId={route.hostId}
              agentId={route.agentId}
              workspaceId={route.workspaceId}
              cwd={ws?.cwd}
              forceDesktopComposer={false}
              onForkAgent={(event) => {
                if (!event.forkedAgentId) return;
                navigateMobile({
                  kind: "agent",
                  hostId: route.hostId,
                  agentId: event.forkedAgentId,
                  workspaceId: route.workspaceId,
                });
                setMobilePanel("workspace");
              }}
            />
          );
        }
        const ws =
          route.kind === "workspace"
            ? findWorkspaceByIds(route.hostId, route.workspaceId)
            : null;
        return (
          <Scroll testID="mobile-workspace-scroll" class="flex-1">
            <View class="gap-4 p-4">
              <View class="gap-1">
                <Text role="header" class="text-lg font-semibold text-foreground">
                  {ws ? (ws.title ?? ws.displayName) : t("mobile.panels.workspace")}
                </Text>
                <Text class="text-base text-muted-foreground">
                  {ws ? ws.cwd : t("shell.workspaceView.noSelectionDesc")}
                </Text>
              </View>

              <Surface variant="card" class="gap-3 p-4">
                <Input
                  testID="mobile-quick-note-input"
                  size="md"
                  value={props.quickDraft()}
                  placeholder={t("mobile.keyboard.quickPrompt")}
                  accessibilityLabel={t("mobile.keyboard.quickPrompt")}
                  iosInputAccessoryViewID={MOBILE_INPUT_ACCESSORY_ID}
                  onChange={({ value }) => props.onQuickDraftChange(value)}
                />
                <View class="flex-row flex-wrap items-center gap-2">
                  <Button
                    testID="mobile-ws-open-sheet-btn"
                    variant="outline"
                    size="md"
                    onPress={() =>
                      void commandBus.execute(COMMAND_IDS.mobileSheetOpen, "button")
                    }
                  >
                    {t("mobile.actions.openSheet")}
                  </Button>
                  <Button
                    testID="mobile-ws-open-sheet-tab-btn"
                    variant="primary"
                    size="md"
                    onPress={() =>
                      void commandBus.execute(COMMAND_IDS.mobileSheetOpenTab, "button")
                    }
                  >
                    {t("mobile.actions.openSheetTab")}
                  </Button>
                  {ws ? (
                    <Button
                      testID="mobile-open-terminal-btn"
                      variant="outline"
                      size="md"
                      onPress={() =>
                        navigateMobile({
                          kind: "terminal",
                          hostId: ws.hostId,
                          workspaceId: ws.workspaceId,
                        })
                      }
                    >
                      {t("terminal.openTab")}
                    </Button>
                  ) : null}
                </View>
              </Surface>

              <Surface variant="muted" class="gap-2 p-4">
                <View
                  class="flex-row items-center justify-between gap-2"
                  style={{ minHeight: rowHeight() }}
                >
                  <Text class="text-base text-foreground">
                    {t("mobile.info.persistentTabsCount", {
                      count: listPersistentDockPanelIds().length,
                    })}
                  </Text>
                  <Badge variant="outline" size="sm">
                    {t("mobile.panels.workspace")}
                  </Badge>
                </View>
              </Surface>
            </View>
          </Scroll>
        );
      }}
    </View>
  );
}

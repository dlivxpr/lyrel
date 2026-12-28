import {
  cleanup,
  createAnimatedValue,
  effect,
  fontScale,
  lifecycle,
  platform,
  reduceMotion,
  Scroll,
  signal,
  Text,
  View,
  windowSize,
  type JSX,
  type PanEvent,
} from "nsh";
import { t } from "nsh/i18n";
import { BackHandler } from "nsh/mobile";
import { HostRuntime, type HostApi } from "lyrel-native";
import { COMMAND_IDS, commandBus } from "../actions";
import { NewWorkspaceDialog } from "../composer";
import { SchedulesPage } from "../automation/schedules";
import { ExplorerSidebar } from "../explorer";
import { PluginScreenHost } from "../plugins";
import { hydrateUsagePrefs, UsageModal } from "../usage";
import { voiceSessionStore } from "../voice";
import { currentRoute, type AppRoute } from "../router";
import {
  handleMobileBack,
  isTabletViewport,
  listPersistentDockPanelIds,
  mobileNavDepth,
  mobilePanel,
  mobilePanelIndex,
  mobileSheets,
  mobileSheetTabCount,
  navigateMobile,
  pushMobileSheet,
  pushMobileSheetTab,
  resolveSwipeTargetPanel,
  setMobilePanel,
  setShellStatusBanner,
  shellStatusBanner,
  type MobilePanel,
} from "../store";
import {
  Badge,
  Button,
  createNavStack,
  currentDensity,
  Icon,
  IconButton,
  Input,
  motionReducedDuration,
  motionSpring,
  NavPage,
  NavStack,
  scaledMinRowHeight,
  Separator,
  SplitView,
  Surface,
  type IconName,
} from "../ui";
import { AgentSessionPane } from "./AgentSessionPane";
import { CommandCenter } from "./CommandCenter";
import {
  findWorkspaceByIds,
  hostsMirror,
  projectsMirror,
  refreshDirectoryMirror,
  type DirectoryWorkspaceView,
} from "./directory_state";
import {
  MOBILE_INPUT_ACCESSORY_ID,
  MobileInputAccessory,
} from "./MobileInputAccessory";
import { MobileSheetStack } from "./MobileSheetStack";
import { Sidebar } from "./Sidebar";
import { TerminalPane } from "./TerminalPane";
import {
  ArchivedWorkspacesDialog,
  runSafeArchiveWorkspaceFlow,
} from "./WorkspaceArchiveFlow";

export interface MobileShellProps {
  /** Renders the Settings page inside the mobile workspace panel/column. */
  renderSettings: () => JSX.Element;
  /** Renders the preserved Slice 0 UI Gallery debug view. */
  renderGallery: () => JSX.Element;
}

function registerMobileCommands(): () => void {
  const stops: Array<() => void> = [];

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.mobilePanelSidebar,
      label: () => t("mobile.actions.openSidebar"),
      group: () => t("shell.commandCenter.groupNavigation"),
      run: () => setMobilePanel("sidebar"),
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.mobilePanelWorkspace,
      label: () => t("mobile.actions.openWorkspace"),
      group: () => t("shell.commandCenter.groupNavigation"),
      run: () => setMobilePanel("workspace"),
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.mobilePanelInfo,
      label: () => t("mobile.actions.openInfo"),
      group: () => t("shell.commandCenter.groupNavigation"),
      run: () => setMobilePanel("info"),
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.mobileSheetOpen,
      label: () => t("mobile.actions.openSheet"),
      group: () => t("shell.commandCenter.groupLayout"),
      run: () => {
        pushMobileSheet({
          title: t("mobile.sheet.detailsTitle"),
          description: t("mobile.sheet.detailsDesc"),
        });
      },
    }),
  );

  stops.push(
    commandBus.registerCommand({
      id: COMMAND_IDS.mobileSheetOpenTab,
      label: () => t("mobile.actions.openSheetTab"),
      group: () => t("shell.commandCenter.groupLayout"),
      run: () => {
        pushMobileSheetTab({
          target: {
            kind: "subagent",
            subagentId: "sub_preview_01",
            title: t("mobile.sheet.subagentTitle"),
            summary: t("mobile.sheet.subagentDesc"),
          },
        });
      },
    }),
  );

  return () => {
    for (const stop of stops) stop();
  };
}

interface MobileInfoPanelProps {
  testID?: string;
}

function MobileInfoPanel(props: MobileInfoPanelProps): JSX.Element {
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

interface MobileWorkspaceBodyProps {
  renderSettings: () => JSX.Element;
  renderGallery: () => JSX.Element;
  quickDraft: () => string;
  onQuickDraftChange: (next: string) => void;
}

function MobileWorkspaceBody(props: MobileWorkspaceBodyProps): JSX.Element {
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
              forceLogsPresentation="sheet"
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

interface MobileTabletShellProps {
  renderSettings: () => JSX.Element;
  renderGallery: () => JSX.Element;
  quickDraft: () => string;
  onQuickDraftChange: (next: string) => void;
  onOpenWorkspace: (ws: DirectoryWorkspaceView) => void;
  onNewWorkspace: () => void;
  onOpenArchived: () => void;
  onArchiveWorkspace: (ws: DirectoryWorkspaceView) => void;
}

function MobileTabletShell(props: MobileTabletShellProps): JSX.Element {
  const sidebarStack = createNavStack(["sidebar"]);
  const contentStack = createNavStack(["workspace"]);
  const detailStack = createNavStack(["info"]);

  return (
    <View testID="mobile-shell-tablet" class="flex-1 bg-background">
      <SplitView
        testID="mobile-split-view"
        columnVisibility="all"
        sidebarWidth={{ min: 240, ideal: 280, max: 360 }}
        contentWidth={{ min: 300, ideal: 420, max: 560 }}
        sidebar={
          <NavStack state={sidebarStack} testID="mobile-split-sidebar-stack">
            {() => (
              <NavPage title={t("mobile.tablet.sidebarTitle")} testID="mobile-split-sidebar-page">
                <Sidebar
                  onOpenWorkspace={props.onOpenWorkspace}
                  onNewWorkspace={props.onNewWorkspace}
                  onOpenArchived={props.onOpenArchived}
                  onArchiveWorkspace={props.onArchiveWorkspace}
                />
              </NavPage>
            )}
          </NavStack>
        }
        content={
          <NavStack state={contentStack} testID="mobile-split-content-stack">
            {() => (
              <NavPage
                title={t("mobile.tablet.contentTitle")}
                testID="mobile-split-content-page"
                headerRight={
                  <IconButton
                    testID="mobile-tablet-settings-btn"
                    icon="settings"
                    size="md"
                    variant="ghost"
                    accessibilityLabel={t("mobile.actions.settings")}
                    onPress={() => navigateMobile({ kind: "settings" })}
                  />
                }
              >
                <MobileWorkspaceBody
                  renderSettings={props.renderSettings}
                  renderGallery={props.renderGallery}
                  quickDraft={props.quickDraft}
                  onQuickDraftChange={props.onQuickDraftChange}
                />
              </NavPage>
            )}
          </NavStack>
        }
        detail={
          <NavStack state={detailStack} testID="mobile-split-detail-stack">
            {() => (
              <NavPage title={t("mobile.tablet.detailTitle")} testID="mobile-split-detail-page">
                <MobileInfoPanel testID="mobile-split-info-panel" />
              </NavPage>
            )}
          </NavStack>
        }
      />
    </View>
  );
}

interface MobilePhoneShellProps {
  renderSettings: () => JSX.Element;
  renderGallery: () => JSX.Element;
  quickDraft: () => string;
  onQuickDraftChange: (next: string) => void;
  onOpenWorkspace: (ws: DirectoryWorkspaceView) => void;
  onNewWorkspace: () => void;
  onOpenArchived: () => void;
  onArchiveWorkspace: (ws: DirectoryWorkspaceView) => void;
}

function MobilePhoneShell(props: MobilePhoneShellProps): JSX.Element {
  const panelWidth = () => {
    const w = windowSize().width;
    return w > 0 ? w : 390;
  };
  const density = () => currentDensity();
  const minTarget = () => density().minTouchTarget;

  // Native UI-thread animated values (zero JS frame loops).
  // `offsetAnim` drives spring slide offset relative to the resting `left` position;
  // `dragX` binds live finger pan translation on the UI thread;
  // `panelOpacity` drives the 150ms opacity fade fallback under `reduceMotion()`.
  const offsetAnim = createAnimatedValue(0);
  const dragX = createAnimatedValue(0);
  const panelOpacity = createAnimatedValue(1);

  let lastPanel: MobilePanel = mobilePanel();

  effect(() => {
    const panel = mobilePanel();
    const width = panelWidth();
    const reduced = reduceMotion();

    if (panel !== lastPanel) {
      const delta = mobilePanelIndex(panel) - mobilePanelIndex(lastPanel);
      if (reduced) {
        offsetAnim.set(0);
        dragX.set(0);
        panelOpacity.set(0.65);
        void panelOpacity.timing(1, {
          duration: motionReducedDuration.slow,
          easing: "easeOut",
        });
      } else {
        panelOpacity.set(1);
        offsetAnim.set(delta * width);
        void dragX.spring(0, motionSpring.snappy);
        void offsetAnim.spring(0, motionSpring.snappy);
      }
      lastPanel = panel;
    } else if (reduced) {
      offsetAnim.set(0);
      dragX.set(0);
      panelOpacity.set(1);
    }
  });

  const handlePanEnd = (event: PanEvent) => {
    if (event.cancelled) {
      dragX.set(0);
      return;
    }
    const next = resolveSwipeTargetPanel(
      mobilePanel(),
      event.translation.x,
      event.velocity.x,
      panelWidth(),
    );
    if (reduceMotion()) {
      dragX.set(0);
    } else {
      void dragX.spring(0, motionSpring.snappy);
    }
    setMobilePanel(next);
  };

  const tabItems: readonly { id: MobilePanel; icon: IconName; label: () => string; a11y: () => string }[] = [
    {
      id: "sidebar",
      icon: "folder",
      label: () => t("mobile.panels.sidebar"),
      a11y: () => t("mobile.actions.openSidebar"),
    },
    {
      id: "workspace",
      icon: "terminal",
      label: () => t("mobile.panels.workspace"),
      a11y: () => t("mobile.actions.openWorkspace"),
    },
    {
      id: "info",
      icon: "info",
      label: () => t("mobile.panels.info"),
      a11y: () => t("mobile.actions.openInfo"),
    },
  ];

  const activeTitle = () => {
    const panel = mobilePanel();
    if (panel === "sidebar") return t("mobile.panels.sidebar");
    if (panel === "info") return t("mobile.panels.info");
    const route = currentRoute();
    if (route.kind === "settings") return t("shell.settings.title");
    if (route.kind === "gallery") return t("shell.titleBar.gallery");
    if (route.kind === "plugin") return route.pluginId;
    return t("mobile.panels.workspace");
  };

  const showBack = () => mobilePanel() !== "workspace" || mobileNavDepth() > 0;

  return (
    <View testID="mobile-shell-phone" class="flex-1 bg-background text-foreground">
      {/* Compact mobile header with touch targets >= 44pt (iOS) / >= 48dp (Android). */}
      <View
        testID="mobile-header"
        class="flex-row items-center justify-between gap-2 border-b border-border bg-sidebar px-2 py-1"
        style={{ minHeight: scaledMinRowHeight(minTarget() + 8, fontScale()) }}
      >
        <View class="flex-row items-center gap-1">
          {() =>
            showBack() ? (
              <IconButton
                testID="mobile-header-back-btn"
                icon="chevron-left"
                size="md"
                variant="ghost"
                accessibilityLabel={t("mobile.actions.back")}
                onPress={() => {
                  handleMobileBack();
                }}
              />
            ) : (
              <IconButton
                testID="mobile-header-sidebar-btn"
                icon="folder"
                size="md"
                variant="ghost"
                accessibilityLabel={t("mobile.actions.openSidebar")}
                onPress={() => setMobilePanel("sidebar")}
              />
            )
          }
          <Text role="header" class="text-base font-semibold text-sidebar-foreground">
            {activeTitle()}
          </Text>
        </View>

        <View class="flex-row items-center gap-1">
          <IconButton
            testID="mobile-header-search-btn"
            icon="search"
            size="md"
            variant="ghost"
            accessibilityLabel={t("mobile.actions.commandCenter")}
            onPress={() => void commandBus.execute(COMMAND_IDS.commandCenterOpen, "button")}
          />
          <IconButton
            testID="mobile-header-settings-btn"
            icon="settings"
            size="md"
            variant="ghost"
            selected={currentRoute().kind === "settings"}
            accessibilityLabel={t("mobile.actions.settings")}
            onPress={() => {
              navigateMobile({ kind: "settings" });
              setMobilePanel("workspace");
            }}
          />
        </View>
      </View>

      {/* 3-panel native spring swipe viewport (zero JS timer loops). */}
      <View
        testID="mobile-swipe-viewport"
        class="min-h-0 flex-1 overflow-hidden"
        pan={{ x: dragX }}
        panActivation={{ activeOffsetX: 12, failOffsetY: 16 }}
        onPanEnd={handlePanEnd}
      >
        <View
          testID="mobile-swipe-track"
          class="flex-row"
          style={{
            position: "absolute",
            top: 0,
            bottom: 0,
            left: -(mobilePanelIndex(mobilePanel()) * panelWidth()),
            width: panelWidth() * 3,
            opacity: panelOpacity,
            transform: [{ translateX: offsetAnim }, { translateX: dragX }],
          }}
        >
          <View
            testID="mobile-panel-sidebar"
            class="h-full border-r border-border bg-sidebar"
            style={{ width: panelWidth() }}
          >
            <Sidebar
              onOpenWorkspace={props.onOpenWorkspace}
              onNewWorkspace={props.onNewWorkspace}
              onOpenArchived={props.onOpenArchived}
              onArchiveWorkspace={props.onArchiveWorkspace}
            />
          </View>

          <View
            testID="mobile-panel-workspace"
            class="h-full bg-background"
            style={{ width: panelWidth() }}
          >
            <MobileWorkspaceBody
              renderSettings={props.renderSettings}
              renderGallery={props.renderGallery}
              quickDraft={props.quickDraft}
              onQuickDraftChange={props.onQuickDraftChange}
            />
          </View>

          <View
            testID="mobile-panel-info"
            class="h-full border-l border-border bg-background"
            style={{ width: panelWidth() }}
          >
            <MobileInfoPanel testID="mobile-info-content" />
          </View>
        </View>
      </View>

      {/* Accessible bottom 3-panel switcher (touch target >= 44pt / 48dp, body >= 16pt). */}
      <View
        testID="mobile-panel-switcher"
        role="tablist"
        class="flex-row items-stretch border-t border-border bg-sidebar px-2 py-1"
      >
        {tabItems.map((item) => (
          <View class="flex-1 px-1">
            <Button
              testID={`mobile-tab-${item.id}`}
              role="tab"
              variant={mobilePanel() === item.id ? "secondary" : "ghost"}
              size="md"
              selected={mobilePanel() === item.id}
              accessibilityLabel={item.a11y()}
              class="w-full"
              onPress={() => setMobilePanel(item.id)}
            >
              <View class="flex-row items-center justify-center gap-1.5">
                <Icon
                  name={item.icon}
                  size="sm"
                  tone={mobilePanel() === item.id ? "primary-foreground" : "muted-foreground"}
                />
                <Text
                  class={
                    mobilePanel() === item.id
                      ? "text-base font-medium text-primary-foreground"
                      : "text-base font-normal text-foreground"
                  }
                >
                  {item.label()}
                </Text>
              </View>
            </Button>
          </View>
        ))}
      </View>
    </View>
  );
}

/**
 * Non-desktop adaptive application shell (`platform.desktop === false`):
 * - Tablet (`>= 700pt`): native `SplitView` with sidebar / content / detail `NavStack`s
 * - Phone (`< 700pt`): Left (`sidebar`) / Center (`workspace`) / Right (`info`)
 *   3-panel native spring swipe with `reduceMotion` `150ms` opacity fallback
 * - Single global **Sheet** stack supporting transient **Sheet tab** views
 * - iOS `InputAccessoryView` keyboard bar (omitted on non-iOS)
 * - Android `BackHandler` popping strictly: top overlay/`Sheet` → center panel → nav stack
 */
export function MobileShell(props: MobileShellProps): JSX.Element {
  void hydrateUsagePrefs();
  const disposeVoiceCallbacks = voiceSessionStore.setCallbacks({
    onOpenSpeechSettings: () => {
      void voiceSessionStore.closePanel("sheet_closed");
      navigateMobile({ kind: "settings", section: "speech" });
      setMobilePanel("workspace");
    },
    onOpenTimeline: ({ hostId, agentId }) => {
      void voiceSessionStore.closePanel("sheet_closed");
      if (!hostId || !agentId) return;
      navigateMobile({ kind: "agent", hostId, agentId });
      setMobilePanel("workspace");
    },
  });
  cleanup(disposeVoiceCallbacks);
  effect(() => {
    const state = lifecycle();
    if (state === "background" || state === "inactive") {
      let alive = true;
      queueMicrotask(() => {
        if (alive) void voiceSessionStore.handleLifecycleChange(state);
      });
      cleanup(() => {
        alive = false;
      });
    }
  });
  const quickDraft = signal("");
  const newWorkspaceOpen = signal(false);
  const archivedOpen = signal(false);
  const statusNotice = signal<string | null>(null);
  const stopCommands = registerMobileCommands();

  const stops: Array<() => void> = [stopCommands];
  if (platform.os === "android") {
    stops.push(BackHandler.on("press", () => handleMobileBack()));
  }

  cleanup(() => {
    for (const stop of stops) stop();
  });

  const activeHost = () =>
    hostsMirror().find((h) => h.state === "connected") ?? hostsMirror()[0] ?? null;

  const resolveActiveHostApi = (): HostApi | null => {
    const target = activeHost();
    if (!target) return null;
    try {
      return HostRuntime.getApi(target.hostId);
    } catch {
      return null;
    }
  };

  const handleOpenNewWorkspace = () => {
    if (activeHost()?.state === "connected") {
      newWorkspaceOpen.set(true);
    } else {
      navigateMobile({ kind: "settings", section: "hosts" });
      setMobilePanel("workspace");
    }
  };

  const handleArchiveWorkspace = (ws: DirectoryWorkspaceView) => {
    void runSafeArchiveWorkspaceFlow({
      hostId: ws.hostId,
      workspaceId: ws.workspaceId,
      workspaceName: ws.title ?? ws.displayName,
      onArchived: async () => {
        await refreshDirectoryMirror();
      },
      onNotice: ({ message }) => statusNotice.set(message),
    });
  };

  const handleOpenWorkspace = (ws: DirectoryWorkspaceView) => {
    navigateMobile({
      kind: "workspace",
      hostId: ws.hostId,
      workspaceId: ws.workspaceId,
    });
    setMobilePanel("workspace");
  };

  return (
    <View testID="mobile-shell-root" class="flex-1 bg-background text-foreground">
      {() => {
        const notice = statusNotice() ?? shellStatusBanner();
        return notice ? (
          <View
            testID="mobile-status-banner"
            class="flex-row items-center justify-between gap-2 border-b border-border bg-muted px-3 py-1.5"
          >
            <Text class="flex-1 text-xs text-muted-foreground">{notice}</Text>
            <Button
              variant="ghost"
              size="sm"
              onPress={() => {
                statusNotice.set(null);
                setShellStatusBanner(null);
              }}
            >
              {t("ui.dismiss")}
            </Button>
          </View>
        ) : null;
      }}

      {() =>
        isTabletViewport(windowSize().width) ? (
          <MobileTabletShell
            renderSettings={props.renderSettings}
            renderGallery={props.renderGallery}
            quickDraft={quickDraft}
            onQuickDraftChange={(next) => quickDraft.set(next)}
            onOpenWorkspace={handleOpenWorkspace}
            onNewWorkspace={handleOpenNewWorkspace}
            onOpenArchived={() => archivedOpen.set(true)}
            onArchiveWorkspace={handleArchiveWorkspace}
          />
        ) : (
          <MobilePhoneShell
            renderSettings={props.renderSettings}
            renderGallery={props.renderGallery}
            quickDraft={quickDraft}
            onQuickDraftChange={(next) => quickDraft.set(next)}
            onOpenWorkspace={handleOpenWorkspace}
            onNewWorkspace={handleOpenNewWorkspace}
            onOpenArchived={() => archivedOpen.set(true)}
            onArchiveWorkspace={handleArchiveWorkspace}
          />
        )
      }

      <MobileInputAccessory
        onInsertAt={() => quickDraft.update((prev) => `${prev}@`)}
        onInsertSlash={() => quickDraft.update((prev) => `${prev}/`)}
        onDismiss={() => {
          // Focus dismissal is handled natively on iOS keyboard accessory action.
        }}
      />

      <NewWorkspaceDialog
        open={newWorkspaceOpen()}
        projects={
          activeHost()
            ? projectsMirror().filter((p) => p.hostId === activeHost()!.hostId)
            : []
        }
        getApi={resolveActiveHostApi}
        disposeApi
        onOpenChange={(open) => newWorkspaceOpen.set(open)}
        onWorkspaceCreated={({ title, cwd }) => {
          statusNotice.set(
            t("composerDeep.newWorkspaceProgressCreated", { name: title ?? cwd }),
          );
          void refreshDirectoryMirror();
        }}
      />

      <ArchivedWorkspacesDialog
        open={archivedOpen()}
        hostId={activeHost()?.hostId ?? null}
        onOpenChange={(open) => archivedOpen.set(open)}
        onRestored={(_id, name) => {
          statusNotice.set(t("shell.archive.undoSuccess", { name }));
          void refreshDirectoryMirror();
        }}
      />

      <MobileSheetStack />
      <CommandCenter />
      <UsageModal />
    </View>
  );
}

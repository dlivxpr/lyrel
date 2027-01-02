import {
  createAnimatedValue,
  effect,
  fontScale,
  platform,
  reduceMotion,
  Text,
  View,
  windowSize,
  type JSX,
  type PanEvent,
} from "nsh";
import { t } from "nsh/i18n";
import { COMMAND_IDS, commandBus } from "../actions";
import { Sidebar } from "../components/Sidebar";
import { currentRoute } from "../router";
import {
  handleMobileBack,
  mobileNavDepth,
  mobilePanel,
  mobilePanelIndex,
  navigateMobile,
  resolveSwipeTargetPanel,
  setMobilePanel,
  type MobilePanel,
} from "../store";
import type { DirectoryWorkspaceView } from "../store/workspace_catalog_store";
import {
  currentDensity,
  IconButton,
  motionReducedDuration,
  motionSpring,
  scaledMinRowHeight,
  WindowDragBar,
} from "../ui";
import { MobileInfoPanel, MobileWorkspaceBody } from "./MobileShellPanels";

export interface MobilePhoneShellProps {
  renderSettings: () => JSX.Element;
  renderGallery: () => JSX.Element;
  quickDraft: () => string;
  onQuickDraftChange: (next: string) => void;
  onOpenWorkspace: (ws: DirectoryWorkspaceView) => void;
  onNewWorkspace: () => void;
  onOpenArchived: () => void;
  onArchiveWorkspace: (ws: DirectoryWorkspaceView) => void;
}

/** Phone 3-screen swipe shell (`sidebar` / `workspace` / `info`). */
export function MobilePhoneShell(props: MobilePhoneShellProps): JSX.Element {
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
      <WindowDragBar
        testID="mobile-header"
        class="justify-between gap-2 border-b border-border bg-sidebar px-2 py-1"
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
            testID="mobile-header-info-btn"
            icon="info"
            size="md"
            variant="ghost"
            selected={mobilePanel() === "info"}
            accessibilityLabel={t("mobile.actions.openInfo")}
            onPress={() => setMobilePanel("info")}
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
      </WindowDragBar>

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
    </View>
  );
}

import { View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { Sidebar } from "../components/Sidebar";
import { navigateMobile } from "../store";
import type { DirectoryWorkspaceView } from "../store/workspace_catalog_store";
import {
  createNavStack,
  IconButton,
  NavPage,
  NavStack,
  SplitView,
} from "../ui";
import { MobileInfoPanel, MobileWorkspaceBody } from "./MobileShellPanels";

export interface MobileTabletShellProps {
  renderSettings: () => JSX.Element;
  renderGallery: () => JSX.Element;
  quickDraft: () => string;
  onQuickDraftChange: (next: string) => void;
  onOpenWorkspace: (ws: DirectoryWorkspaceView) => void;
  onNewWorkspace: () => void;
  onOpenArchived: () => void;
  onArchiveWorkspace: (ws: DirectoryWorkspaceView) => void;
}

/** Tablet 3-pane adaptive `SplitView` shell (`sidebar` / `content` / `detail`). */
export function MobileTabletShell(props: MobileTabletShellProps): JSX.Element {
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

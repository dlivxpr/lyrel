import { signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { COMMAND_IDS, commandBus } from "../actions";
import {
  workspaceServiceHealthSummary,
  WorkspaceScriptsPanel,
} from "../automation/scripts";
import { formatDeepLink, isMultiWindowSupported, type AppRoute } from "../router";
import {
  bumpPanelCounter,
  panelCounter,
  resolveLabelsForWorkspace,
} from "../store";
import {
  Button,
  Empty,
  LabelChip,
  Separator,
  StatusPill,
  Surface,
} from "../ui";
import { mergedLabelsMirror, type DirectoryWorkspaceView } from "./directory_state";

export interface WorkspaceViewProps {
  /** Stable DockArea panel id (preserves state across split/move/zoom). */
  panelId: string;
  /** Currently selected workspace record (if any). */
  workspace?: DirectoryWorkspaceView | null;
  /** Called when user clicks "Open Side pane". */
  onOpenSidePane?: () => void;
  /** Called when user clicks "New Mock Agent" to open a live streaming Agent session Tab. */
  onOpenMockAgent?: (ws: DirectoryWorkspaceView) => void;
  /** Called when user opens a Terminal Tab or Side pane for this Workspace. */
  onOpenTerminal?: (ws: DirectoryWorkspaceView, mode: "tab" | "side") => void;
  /** Called when user opens the multi-tab Editor panel for this Workspace. */
  onOpenEditor?: (ws: DirectoryWorkspaceView) => void;
  /** Called when user opens the Diff review panel for this Workspace. */
  onOpenDiff?: (ws: DirectoryWorkspaceView) => void;
  /** Called when user opens the Branch switcher / Git panel for this Workspace. */
  onOpenBranches?: (ws: DirectoryWorkspaceView) => void;
  /** Called when user opens the Forge PR/MR panel for this Workspace. */
  onOpenForge?: (ws: DirectoryWorkspaceView) => void;
  /** Called when user opens an in-app Browser Tab for this Workspace. */
  onOpenBrowser?: (ws: DirectoryWorkspaceView) => void;
  /** Called when user opens the Scripts & Services panel externally (e.g. Dock tab). */
  onOpenScripts?: (ws: DirectoryWorkspaceView) => void;
  /** Called when user opens the Durable Workflows panel for this Workspace. */
  onOpenWorkflows?: (ws: DirectoryWorkspaceView) => void;
  /** Called when user clicks "Open in new window". */
  onOpenInNewWindow?: (route: AppRoute) => void;
  /** Called when user copies the deep link. */
  onCopyDeepLink?: (link: string) => void;
}

/**
 * Primary Workspace overview pane rendered inside `DockArea`.
 * Holds a small panel-local keep-alive counter (backed by store keyed by `panelId`)
 * so panel preservation across `DockArea` split/move/zoom is visibly verifiable.
 */
export function WorkspaceView(props: WorkspaceViewProps): JSX.Element {
  const scriptsExpanded = signal(false);
  const ws = () => props.workspace ?? null;
  const deepLink = () => {
    const current = ws();
    if (!current) return "lyrel://";
    return formatDeepLink({
      kind: "workspace",
      hostId: current.hostId,
      workspaceId: current.workspaceId,
    });
  };
  const labels = () => {
    const current = ws();
    if (!current) return [];
    return resolveLabelsForWorkspace(
      current.hostId,
      current.labels,
      mergedLabelsMirror(),
    );
  };

  return (
    <View testID={`workspace-view-${props.panelId}`} class="flex-1 gap-4 p-4">
      {() => {
        const current = ws();
        if (!current) {
          return (
            <View class="flex-1 items-center justify-center">
              <Empty
                icon="folder"
                title={t("shell.workspaceView.noSelection")}
                description={t("shell.workspaceView.noSelectionDesc")}
                action={
                  <View class="flex-row flex-wrap items-center justify-center gap-2">
                    <Button
                      testID="workspace-open-gallery-btn"
                      variant="primary"
                      size="sm"
                      onPress={() =>
                        void commandBus.execute(COMMAND_IDS.navGallery, "button")
                      }
                    >
                      {t("shell.workspaceView.openGallery")}
                    </Button>
                    <Button
                      testID="workspace-open-side-pane-empty"
                      variant="outline"
                      size="sm"
                      onPress={() => props.onOpenSidePane?.()}
                    >
                      {t("shell.workspaceView.openSidePane")}
                    </Button>
                  </View>
                }
              />
            </View>
          );
        }

        return (
          <View class="gap-4">
            <View class="flex-row flex-wrap items-start justify-between gap-3">
              <View class="min-w-0 flex-1 gap-1">
                <Text role="header" class="text-lg font-semibold text-foreground">
                  {current.title ?? current.displayName}
                </Text>
                <Text class="text-xs text-muted-foreground">
                  {t("shell.workspaceView.hostLabel", { host: current.hostLabel })}
                </Text>
                <Text class="text-xs text-muted-foreground tabular-nums">
                  {t("shell.workspaceView.pathLabel", { path: current.cwd })}
                </Text>
              </View>

              <View class="flex-row flex-wrap items-center gap-2">
                <Button
                  testID="workspace-new-mock-agent-btn"
                  variant="primary"
                  size="sm"
                  onPress={() => props.onOpenMockAgent?.(current)}
                >
                  {t("timeline.openMockAgent")}
                </Button>
                <Button
                  testID="workspace-new-terminal-btn"
                  variant="outline"
                  size="sm"
                  onPress={() => props.onOpenTerminal?.(current, "tab")}
                >
                  {t("terminal.openTab")}
                </Button>
                <Button
                  testID="workspace-new-terminal-side-btn"
                  variant="outline"
                  size="sm"
                  onPress={() => props.onOpenTerminal?.(current, "side")}
                >
                  {t("terminal.openSidePane")}
                </Button>
                <Button
                  testID="workspace-open-editor-btn"
                  variant="outline"
                  size="sm"
                  onPress={() => props.onOpenEditor?.(current)}
                >
                  {t("shell.workspaceView.openEditor")}
                </Button>
                <Button
                  testID="workspace-open-diff-btn"
                  variant="outline"
                  size="sm"
                  onPress={() => props.onOpenDiff?.(current)}
                >
                  {t("shell.workspaceView.openDiff")}
                </Button>
                <Button
                  testID="workspace-open-branches-btn"
                  variant="outline"
                  size="sm"
                  onPress={() => props.onOpenBranches?.(current)}
                >
                  {t("shell.workspaceView.openBranches")}
                </Button>
                <Button
                  testID="workspace-open-forge-btn"
                  variant="outline"
                  size="sm"
                  onPress={() => props.onOpenForge?.(current)}
                >
                  {t("shell.workspaceView.openForge")}
                </Button>
                <Button
                  testID="workspace-open-browser-btn"
                  variant="outline"
                  size="sm"
                  onPress={() => props.onOpenBrowser?.(current)}
                >
                  {t("browser.openTab")}
                </Button>
                <Button
                  testID="workspace-scripts-toggle-btn"
                  variant={scriptsExpanded() ? "secondary" : "outline"}
                  size="sm"
                  expanded={props.onOpenScripts ? undefined : scriptsExpanded()}
                  onPress={() => {
                    if (props.onOpenScripts) {
                      props.onOpenScripts(current);
                    } else {
                      scriptsExpanded.set(!scriptsExpanded());
                    }
                  }}
                >
                  {t("scripts.toggleButton")}
                </Button>
                <Button
                  testID="workspace-open-workflows-btn"
                  variant="outline"
                  size="sm"
                  onPress={() => props.onOpenWorkflows?.(current)}
                >
                  {t("workflows.panel.openPanel")}
                </Button>
                <Button
                  testID="workspace-open-side-pane-btn"
                  variant="outline"
                  size="sm"
                  onPress={() => props.onOpenSidePane?.()}
                >
                  {t("shell.workspaceView.openSidePane")}
                </Button>
                {isMultiWindowSupported() ? (
                  <Button
                    testID="workspace-open-new-window-btn"
                    variant="outline"
                    size="sm"
                    onPress={() =>
                      props.onOpenInNewWindow?.({
                        kind: "workspace",
                        hostId: current.hostId,
                        workspaceId: current.workspaceId,
                      })
                    }
                  >
                    {t("shell.workspaceView.openNewWindow")}
                  </Button>
                ) : null}
                <Button
                  testID="workspace-copy-link-btn"
                  variant="ghost"
                  size="sm"
                  onPress={() => props.onCopyDeepLink?.(deepLink())}
                >
                  {t("shell.workspaceView.copyDeepLink")}
                </Button>
              </View>
            </View>

            {labels().length > 0 ? (
              <View class="flex-row flex-wrap gap-1.5">
                {labels().map((lbl) => (
                  <LabelChip
                    name={lbl.name}
                    color={lbl.color}
                    hostId={lbl.hostId}
                  />
                ))}
              </View>
            ) : null}

            <Separator />

            <Surface variant="card" class="gap-2 p-3">
              <Text class="text-xs font-medium text-muted-foreground">
                {t("shell.workspaceView.lastPromptLabel", {
                  time:
                    current.lastUserMessageAt ??
                    t("shell.workspaceView.neverPrompted"),
                })}
              </Text>
              <Text class="text-xs text-muted-foreground">
                {t("shell.workspaceView.deepLinkLabel", { link: deepLink() })}
              </Text>
              <View class="flex-row items-center gap-2 pt-1">
                {() => {
                  const health = workspaceServiceHealthSummary(
                    current.workspaceId,
                    current.hostId,
                  );
                  const tone =
                    health === "unhealthy"
                      ? "destructive"
                      : health === "healthy"
                        ? "success"
                        : health === "pending"
                          ? "warning"
                          : "muted";
                  const label =
                    health === "unhealthy"
                      ? t("scripts.health.unhealthy")
                      : health === "healthy"
                        ? t("scripts.health.healthy")
                        : health === "pending"
                          ? t("scripts.health.pending")
                          : t("shell.workspaceView.serviceSlotHeading");
                  return (
                    <StatusPill
                      testID="workspace-service-health-pill"
                      size="sm"
                      dot={health !== "unhealthy"}
                      icon={health === "unhealthy" ? "alert-triangle" : undefined}
                      tone={tone}
                    >
                      {label}
                    </StatusPill>
                  );
                }}
                <Text class="text-xs text-muted-foreground">
                  {t("shell.workspaceView.serviceSlotDesc")}
                </Text>
              </View>
            </Surface>

            {() =>
              !props.onOpenScripts && scriptsExpanded() ? (
                <Surface variant="card" bordered radius="md">
                  <WorkspaceScriptsPanel
                    hostId={current.hostId}
                    workspaceId={current.workspaceId}
                    workspaceTitle={current.title ?? current.displayName}
                  />
                </Surface>
              ) : null
            }
          </View>
        );
      }}

      <Surface variant="muted" class="flex-row flex-wrap items-center justify-between gap-2 p-2.5">
        <Text
          testID={`panel-state-count-${props.panelId}`}
          class="text-xs text-muted-foreground tabular-nums"
        >
          {t("shell.dock.panelVisitCount", { count: panelCounter(props.panelId) })}
        </Text>
        <Button
          testID={`panel-state-bump-${props.panelId}`}
          variant="outline"
          size="sm"
          onPress={() => bumpPanelCounter(props.panelId)}
        >
          {t("shell.dock.incrementState")}
        </Button>
      </Surface>
    </View>
  );
}

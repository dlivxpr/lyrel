import { Clipboard, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { COMMAND_IDS, commandBus } from "../actions";
import { WorkspaceScriptsButton } from "../automation/scripts";
import { ArchivedAgentsSubmenu } from "../components/ArchivedAgents";
import type { CheckoutStatusSummary } from "../editor";
import {
  GitActionsSplitButton,
  type GitAction,
  type GitActionId,
} from "../git";
import {
  listPluginPanels,
  listPluginWorkspaceHeaderButtons,
  resolvePluginTitle,
  translatePlugin,
  type PluginPanelContribution,
  type PluginPanelLocation,
} from "../plugins";
import { formatDeepLink, isMultiWindowSupported, type AppRoute } from "../router";
import { setShellStatusBanner } from "../store";
import type { ArchivedAgentSummary } from "../store/archived_agents_store";
import { openImportSessionSheet } from "../store/shell_navigation_store";
import type { DirectoryWorkspaceView } from "../store/workspace_catalog_store";
import {
  toggleWorkspaceSidePane,
  workspaceSidePaneOpen,
  type SidePaneTabKind,
} from "../store/workspace_tabs_store";
import {
  Button,
  Icon,
  IconButton,
  Menu,
  MenuItem,
  MenuSeparator,
  Popover,
  WindowDragBar,
} from "../ui";

export interface WorkspaceHeaderBarProps {
  workspace: DirectoryWorkspaceView;
  sidebarOpen: boolean;
  onToggleSidebar: () => void;
  onNewWorkspace: () => void;
  onOpenArchivedAgent: (agent: ArchivedAgentSummary) => void;
  onOpenUtilityTab: (
    kind: "diff" | "branches" | "forge" | "scripts" | "workflows",
    title: string,
  ) => void;
  onOpenPluginPanel: (
    panel: PluginPanelContribution,
    opts?: { location?: PluginPanelLocation },
  ) => void;
  onOpenInNewWindow?: (route: AppRoute) => void;
  onArchiveWorkspace?: (ws: DirectoryWorkspaceView) => void;
  onOpenBrowserTab: (url?: string) => void;
  onOpenSidePaneTab: (tab: SidePaneTabKind) => void;
  onOpenEditorTab: (relPath?: string | null) => void;
  onOpenTerminalTab: () => void;
  canUseNativePathActions: () => boolean;
  onRunNativePathAction: (action: "open" | "reveal") => Promise<void>;
  gitStatus: () => CheckoutStatusSummary;
  gitActions: () => GitAction[];
  pendingGitActionId: () => GitActionId | null;
}

/**
 * 36pt Workspace header bar containing collapsed-sidebar controls, workspace
 * title & actions menu, plugin header slot, scripts button, open-in split
 * button, Git actions split button, and Explorer sidebar toggle.
 */
export function WorkspaceHeaderBar(props: WorkspaceHeaderBarProps): JSX.Element {
  const headerPopoverOpenKey = signal<string | null>(null);

  return (
    <WindowDragBar
      testID="workspace-header-bar"
      class="justify-between border-b border-border/60 px-3"
    >
      {/* Left: Collapsed sidebar controls + Workspace Title + ··· Actions menu */}
      <View class="min-w-0 flex-1 flex-row items-center gap-1.5">
        {() =>
          !props.sidebarOpen ? (
            <>
              <IconButton
                testID="collapsed-toggle-sidebar-btn"
                icon="panel-left"
                size="sm"
                variant="ghost"
                accessibilityLabel={t("shell.titleBar.toggleSidebar")}
                onPress={props.onToggleSidebar}
              />
              <IconButton
                testID="collapsed-search-btn"
                icon="search"
                size="sm"
                variant="ghost"
                accessibilityLabel={t("shell.titleBar.commandCenter")}
                onPress={() =>
                  void commandBus.execute(COMMAND_IDS.commandCenterOpen, "button")
                }
              />
              <IconButton
                testID="collapsed-new-workspace-btn"
                icon="plus"
                size="sm"
                variant="ghost"
                accessibilityLabel={t("shell.sidebar.itemNewWorkspace")}
                onPress={props.onNewWorkspace}
              />
            </>
          ) : null
        }

        <Text
          role="header"
          class="min-w-0 truncate text-sm font-medium text-foreground"
        >
          {props.workspace.title ?? props.workspace.displayName}
        </Text>

        {(() => {
          const projLabel =
            props.workspace.displayName &&
            props.workspace.displayName !== props.workspace.title
              ? props.workspace.displayName
              : props.workspace.cwd.split(/[\\/]/).filter(Boolean).pop();
          if (!projLabel) return null;
          return (
            <Text
              testID="workspace-header-project-badge"
              class="shrink-0 truncate text-xs text-muted-foreground"
            >
              {projLabel}
            </Text>
          );
        })()}

        <Menu
          testID="workspace-actions-menu-btn"
          trigger={
            <View
              accessibilityLabel={t("workspaceHeader.actions")}
              class="size-7 items-center justify-center rounded-md hover:bg-accent/60"
            >
              <Icon name="more-horizontal" size="sm" tone="muted-foreground" />
            </View>
          }
        >
          <MenuItem
            testID="workspace-menu-copy-path"
            icon="copy"
            onSelect={() => {
              void Clipboard.writeText(props.workspace.cwd).catch(() => {});
              setShellStatusBanner(`Copied path: ${props.workspace.cwd}`);
            }}
          >
            {t("workspaceHeader.copyPath")}
          </MenuItem>
          {props.workspace.branch ? (
            <MenuItem
              testID="workspace-menu-copy-branch"
              icon="git-branch"
              onSelect={() => {
                if (!props.workspace.branch) return;
                void Clipboard.writeText(props.workspace.branch).catch(() => {});
                setShellStatusBanner(`Copied branch: ${props.workspace.branch}`);
              }}
            >
              {t("workspaceHeader.copyBranch")}
            </MenuItem>
          ) : null}
          <MenuItem
            testID="workspace-menu-import-session"
            icon="download"
            onSelect={() => openImportSessionSheet()}
          >
            {t("newWorkspace.importSession")}
          </MenuItem>
          <ArchivedAgentsSubmenu
            hostId={props.workspace.hostId}
            workspaceId={props.workspace.workspaceId}
            onSelectAgent={props.onOpenArchivedAgent}
          />
          <MenuSeparator />
          <MenuItem
            onSelect={() => props.onOpenUtilityTab("scripts", t("scripts.toggleButton"))}
          >
            {t("scripts.toggleButton")}
          </MenuItem>
          <MenuItem
            onSelect={() =>
              props.onOpenUtilityTab("workflows", t("workflows.panel.title"))
            }
          >
            {t("workflows.panel.openPanel")}
          </MenuItem>
          <MenuItem
            onSelect={() =>
              props.onOpenUtilityTab("branches", t("shell.dock.branchesTab"))
            }
          >
            {t("shell.workspaceView.openBranches")}
          </MenuItem>
          <MenuItem
            onSelect={() => props.onOpenUtilityTab("forge", t("shell.dock.forgeTab"))}
          >
            {t("shell.workspaceView.openForge")}
          </MenuItem>
          {() => {
            const wsPanels = listPluginPanels("workspace");
            if (wsPanels.length === 0) return null;
            return (
              <>
                <MenuSeparator />
                {wsPanels.map((panel) => (
                  <MenuItem
                    testID={`workspace-menu-plugin-panel-${panel.pluginId}-${panel.id}`}
                    icon={panel.icon ?? "blocks"}
                    onSelect={() => props.onOpenPluginPanel(panel, { location: "workspace" })}
                  >
                    {resolvePluginTitle(
                      panel.title,
                      {
                        hostId: props.workspace.hostId,
                        params: {},
                        t: (k, p) => translatePlugin(panel.pluginId, k, p),
                      },
                      panel.id,
                    )}
                  </MenuItem>
                ))}
              </>
            );
          }}
          <MenuSeparator />
          <MenuItem
            onSelect={() => {
              const link = formatDeepLink({
                kind: "workspace",
                hostId: props.workspace.hostId,
                workspaceId: props.workspace.workspaceId,
              });
              setShellStatusBanner(
                `${t("shell.actions.deepLinkCopied")}: ${link}`,
              );
            }}
          >
            {t("shell.workspaceView.copyDeepLink")}
          </MenuItem>
          {isMultiWindowSupported() && props.onOpenInNewWindow ? (
            <MenuItem
              onSelect={() =>
                props.onOpenInNewWindow?.({
                  kind: "workspace",
                  hostId: props.workspace.hostId,
                  workspaceId: props.workspace.workspaceId,
                })
              }
            >
              {t("shell.workspaceView.openNewWindow")}
            </MenuItem>
          ) : null}
          {props.onArchiveWorkspace ? (
            <>
              <MenuSeparator />
              <MenuItem
                destructive
                onSelect={() => props.onArchiveWorkspace?.(props.workspace)}
              >
                {t("shell.sidebar.contextArchive")}
              </MenuItem>
            </>
          ) : null}
        </Menu>
      </View>

      {/* Right: Plugin Header Buttons + Workspace Scripts + Open-in-Folder/Editor + Commit + Toggle Side Pane */}
      <View class="shrink-0 flex-row items-center gap-1.5">
        {() => {
          const headerBtns = listPluginWorkspaceHeaderButtons();
          if (headerBtns.length === 0) return null;
          const ctx = {
            hostId: props.workspace.hostId,
            workspaceId: props.workspace.workspaceId,
          };
          return (
            <View
              testID="workspace-plugin-header-buttons"
              class="flex-row items-center gap-1"
            >
              {headerBtns.map((btn) => {
                const btnKey = `${btn.pluginId}:${btn.id}`;
                const isDisabled = Boolean(btn.disabled?.());
                const testId = `workspace-plugin-header-btn-${btn.pluginId}-${btn.id}`;
                if (btn.kind === "menu" || (btn.items && btn.items.length > 0)) {
                  return (
                    <Menu
                      testID={`${testId}-menu`}
                      trigger={
                        <View
                          testID={testId}
                          role="button"
                          focusable={!isDisabled}
                          accessibilityLabel={btn.label}
                          accessibilityState={{ disabled: isDisabled }}
                          class={`h-7 flex-row items-center gap-1 rounded-md px-2 ${
                            isDisabled ? "opacity-50" : "hover:bg-accent/60"
                          }`}
                        >
                          {btn.icon ? (
                            <Icon name={btn.icon} size="sm" tone="muted-foreground" />
                          ) : null}
                          <Text class="text-xs font-medium text-foreground">
                            {btn.label}
                          </Text>
                          <Icon name="chevron-down" size="xs" tone="muted-foreground" />
                        </View>
                      }
                    >
                      {(btn.items ?? []).map((entry) => (
                        <MenuItem
                          testID={`${testId}-item-${entry.id}`}
                          icon={entry.icon}
                          disabled={Boolean(isDisabled || entry.disabled)}
                          onSelect={() => {
                            void Promise.resolve(entry.onSelect(ctx)).catch((err) => {
                              setShellStatusBanner(
                                err instanceof Error ? err.message : String(err),
                              );
                            });
                          }}
                        >
                          {entry.label}
                        </MenuItem>
                      ))}
                    </Menu>
                  );
                }

                if (btn.kind === "popover" && btn.renderPopover) {
                  const isOpen = () => headerPopoverOpenKey() === btnKey;
                  const closePopover = () => {
                    if (headerPopoverOpenKey() === btnKey) {
                      headerPopoverOpenKey.set(null);
                    }
                  };
                  let popoverBody: JSX.Element;
                  try {
                    popoverBody = btn.renderPopover({
                      ...ctx,
                      close: closePopover,
                    });
                  } catch (err) {
                    popoverBody = (
                      <Text class="p-2 text-xs text-destructive">
                        {err instanceof Error ? err.message : String(err)}
                      </Text>
                    );
                  }
                  return (
                    <Popover
                      testID={`${testId}-popover`}
                      open={isOpen()}
                      onOpenChange={({ open }) => {
                        if (isDisabled && open) return;
                        headerPopoverOpenKey.set(open ? btnKey : null);
                      }}
                      placement="bottom"
                      align="end"
                      trigger={
                        <View
                          testID={testId}
                          role="button"
                          focusable={!isDisabled}
                          accessibilityLabel={btn.label}
                          accessibilityState={{ disabled: isDisabled }}
                          class={`h-7 flex-row items-center gap-1 rounded-md px-2 ${
                            isDisabled ? "opacity-50" : "hover:bg-accent/60"
                          }`}
                        >
                          {btn.icon ? (
                            <Icon name={btn.icon} size="sm" tone="muted-foreground" />
                          ) : null}
                          <Text class="text-xs font-medium text-foreground">
                            {btn.label}
                          </Text>
                        </View>
                      }
                    >
                      {popoverBody}
                    </Popover>
                  );
                }

                return (
                  <Button
                    testID={testId}
                    variant="ghost"
                    size="sm"
                    disabled={isDisabled}
                    accessibilityLabel={btn.label}
                    onPress={() => {
                      if (!btn.onPress) return;
                      void Promise.resolve(btn.onPress(ctx)).catch((err) => {
                        setShellStatusBanner(
                          err instanceof Error ? err.message : String(err),
                        );
                      });
                    }}
                  >
                    <View class="flex-row items-center gap-1">
                      {btn.icon ? (
                        <Icon name={btn.icon} size="sm" tone="muted-foreground" />
                      ) : null}
                      <Text class="text-xs font-medium text-foreground">{btn.label}</Text>
                    </View>
                  </Button>
                );
              })}
            </View>
          );
        }}
        <WorkspaceScriptsButton
          testID="workspace-scripts-button"
          hostId={props.workspace.hostId}
          workspaceId={props.workspace.workspaceId}
          onOpenPanel={() =>
            props.onOpenUtilityTab("scripts", t("scripts.toggleButton"))
          }
          onOpenUrlInBrowserTab={(url) => props.onOpenBrowserTab(url)}
        />
        <View
          testID="workspace-open-split-group"
          class="h-7 flex-row items-center overflow-hidden rounded-md border border-border bg-surface-1"
        >
          <Button
            testID="workspace-open-primary-btn"
            variant="ghost"
            size="sm"
            class="h-7 rounded-none px-2 hover:bg-accent/60"
            accessibilityLabel={t("workspaceHeader.openInEditor")}
            disabled={!props.canUseNativePathActions()}
            onPress={() => void props.onRunNativePathAction("open")}
          >
            <Icon name="folder" size="sm" tone="foreground" />
          </Button>
          <View class="h-4 w-px bg-border" />
          <Menu
            testID="workspace-open-editor-btn"
            trigger={
              <View
                accessibilityLabel="Choose open target"
                class="h-7 w-6 items-center justify-center hover:bg-accent/60"
              >
                <Icon name="chevron-down" size="sm" tone="muted-foreground" />
              </View>
            }
          >
            <MenuItem
              disabled={!props.canUseNativePathActions()}
              onSelect={() => void props.onRunNativePathAction("open")}
            >
              {t("workspaceHeader.openInDefaultApp")}
            </MenuItem>
            <MenuItem
              disabled={!props.canUseNativePathActions()}
              onSelect={() => void props.onRunNativePathAction("reveal")}
            >
              {t("workspaceHeader.showInFileManager")}
            </MenuItem>
            <MenuSeparator />
            <MenuItem onSelect={() => props.onOpenSidePaneTab("files")}>
              {t("explorer.title")}
            </MenuItem>
            <MenuItem onSelect={() => props.onOpenEditorTab(null)}>
              {t("shell.workspaceView.openEditor")}
            </MenuItem>
            <MenuItem onSelect={() => props.onOpenTerminalTab()}>
              {t("terminal.openTab")}
            </MenuItem>
          </Menu>
        </View>

        <View
          testID="workspace-git-commit-split-group"
          class="flex-row items-center"
        >
          <GitActionsSplitButton
            testID="workspace-header-git-actions"
            actions={props.gitActions()}
            pendingActionId={props.pendingGitActionId()}
            baseRef={props.gitStatus().defaultBranch}
            onError={(err) => setShellStatusBanner(String(err))}
          />
        </View>

        <IconButton
          testID="workspace-toggle-side-pane-btn"
          icon="panel-right"
          size="sm"
          variant="ghost"
          selected={workspaceSidePaneOpen()}
          accessibilityLabel={t("workspaceHeader.toggleSidePane")}
          onPress={() => toggleWorkspaceSidePane()}
        />
      </View>
    </WindowDragBar>
  );
}

import { Clipboard, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { HostRuntime } from "lyrel-native";
import { isMultiWindowSupported } from "../router";
import { setShellStatusBanner, toggleWorkspaceSelection } from "../store";
import { markWorkspaceUnread } from "../store/workspace_attention_store";
import {
  mergedLabelsMirror,
  refreshDirectoryMirror,
  type DirectoryWorkspaceView,
} from "../store/workspace_catalog_store";
import { MenuItem, MenuSeparator, Submenu } from "../ui";

export interface WorkspaceContextMenuItemsProps {
  workspace: DirectoryWorkspaceView;
  wsKey: string;
  canUseNativePathActions: (hostId: string) => boolean;
  onRunNativePathAction: (ws: DirectoryWorkspaceView, action: "open" | "reveal") => Promise<void>;
  onOpenWorkspace: (ws: DirectoryWorkspaceView) => void;
  onOpenWorkspaceInNewWindow?: (ws: DirectoryWorkspaceView) => void;
  onCopyWorkspaceLink?: (ws: DirectoryWorkspaceView) => void;
  onBeginRename: (ws: DirectoryWorkspaceView) => void;
  onArchiveWorkspace?: (ws: DirectoryWorkspaceView) => void;
}

/**
 * Shared menu items rendered for both the workspace row `ContextMenu` and
 * the pointer-hover trailing `Menu` button.
 */
export function WorkspaceContextMenuItems(
  props: WorkspaceContextMenuItemsProps,
): JSX.Element {
  const ws = props.workspace;
  const wsKey = props.wsKey;
  const rowId = `sidebar-ws-${ws.hostId}-${ws.workspaceId}`;
  const hostLabels = mergedLabelsMirror().filter((l) => l.hostId === ws.hostId);

  return (
    <>
      <MenuItem icon="arrow-up-right" onSelect={() => props.onOpenWorkspace(ws)}>
        {t("shell.sidebar.openWorkspace")}
      </MenuItem>
      {isMultiWindowSupported() && props.onOpenWorkspaceInNewWindow ? (
        <MenuItem icon="external-link" onSelect={() => props.onOpenWorkspaceInNewWindow?.(ws)}>
          {t("shell.workspaceView.openNewWindow")}
        </MenuItem>
      ) : null}
      {props.onCopyWorkspaceLink ? (
        <MenuItem icon="link" onSelect={() => props.onCopyWorkspaceLink?.(ws)}>
          {t("shell.workspaceView.copyDeepLink")}
        </MenuItem>
      ) : null}
      <MenuItem
        icon="copy"
        onSelect={() => {
          void Clipboard.writeText(ws.cwd).catch(() => {});
          setShellStatusBanner(t("sidebar.workspace.toasts.pathCopied"));
        }}
      >
        {t("sidebar.workspace.actions.copyPath")}
      </MenuItem>
      {ws.branch ? (
        <MenuItem
          icon="git-branch"
          onSelect={() => {
            if (!ws.branch) return;
            void Clipboard.writeText(ws.branch).catch(() => {});
            setShellStatusBanner(t("sidebar.workspace.toasts.branchNameCopied"));
          }}
        >
          {t("sidebar.workspace.actions.copyBranchName")}
        </MenuItem>
      ) : null}
      <MenuSeparator />
      <MenuItem icon="pencil" onSelect={() => props.onBeginRename(ws)}>
        {t("shell.sidebar.renameWorkspace")}
      </MenuItem>
      <MenuItem
        icon={ws.pinned ? "pin-off" : "pin"}
        onSelect={() => {
          void HostRuntime.getApi(ws.hostId)
            .setWorkspacePin(ws.workspaceId, !ws.pinned)
            .then(() => refreshDirectoryMirror());
        }}
      >
        {ws.pinned ? t("shell.sidebar.unpin") : t("shell.sidebar.pin")}
      </MenuItem>
      <MenuItem
        testID={`${rowId}-mark-unread`}
        icon="circle-dot"
        onSelect={() => {
          void markWorkspaceUnread(ws.hostId, ws.workspaceId).catch((err) =>
            setShellStatusBanner(String(err)),
          );
        }}
      >
        {t("notifications.markUnread")}
      </MenuItem>
      <MenuItem icon="square-check-big" onSelect={() => toggleWorkspaceSelection(wsKey)}>
        {t("shell.sidebar.selectWorkspaces")}
      </MenuItem>
      <MenuItem
        icon="app-window"
        disabled={!props.canUseNativePathActions(ws.hostId)}
        onSelect={() => void props.onRunNativePathAction(ws, "open")}
      >
        {t("workspaceHeader.openInDefaultApp")}
      </MenuItem>
      <MenuItem
        icon="folder-open"
        disabled={!props.canUseNativePathActions(ws.hostId)}
        onSelect={() => void props.onRunNativePathAction(ws, "reveal")}
      >
        {t("workspaceHeader.showInFileManager")}
      </MenuItem>
      {hostLabels.length > 0 ? (
        <Submenu trigger={t("shell.sidebar.labels")} backLabel={t("shell.sidebar.back")}>
          {hostLabels.map((lbl) => {
            const assigned = ws.labels.some(
              (name) => name.toLowerCase() === lbl.name.toLowerCase(),
            );
            return (
              <MenuItem
                checked={assigned}
                closeOnSelect={false}
                onSelect={() => {
                  void HostRuntime.getApi(ws.hostId)
                    .setWorkspaceLabelAssignment(ws.workspaceId, lbl.name, !assigned)
                    .then(() => refreshDirectoryMirror());
                }}
              >
                {lbl.name}
              </MenuItem>
            );
          })}
        </Submenu>
      ) : null}
      {props.onArchiveWorkspace ? (
        <>
          <MenuSeparator />
          <MenuItem
            icon="archive"
            destructive
            onSelect={() => props.onArchiveWorkspace?.(ws)}
          >
            {t("shell.sidebar.contextArchive")}
          </MenuItem>
        </>
      ) : null}
    </>
  );
}

import { signal } from "nsh";
import { t } from "nsh/i18n";
import { HostRuntime, type HostApi } from "lyrel-native";
import { runSafeArchiveWorkspaceFlow } from "../components/WorkspaceArchiveFlow";
import { setShellStatusBanner } from "../store";
import {
  refreshDirectoryMirror,
  type DirectoryWorkspaceView,
} from "../store/workspace_catalog_store";

export interface PendingUndoArchive {
  readonly hostId: string;
  readonly workspaceId: string;
  readonly name: string;
}

export interface WorkspaceArchiveUndoDeps {
  isViewingWorkspace: (hostId: string, workspaceId: string) => boolean;
  leaveWorkspace: () => void;
  onNotice?: (message: string) => void;
}

export interface WorkspaceArchiveUndoController {
  lastUndoArchive(): PendingUndoArchive | null;
  undoArchiveBusy(): boolean;
  hasUndoArchive(): boolean;
  clear(): void;
  clearIfMatch(hostId: string, workspaceId: string): void;
  archiveWorkspace(ws: DirectoryWorkspaceView): Promise<void>;
  undoLastArchive(): Promise<void>;
}

const ARCHIVE_UNMOUNT_HANDLE_RELEASE_MS = 180;

/**
 * Coordinates safe **Archive workspace** handle release (leaving the viewed
 * workspace briefly so Windows file/watcher handles release before removal)
 * and single-step **Undo archive** state per shell window.
 */
export function createWorkspaceArchiveUndoController(
  deps: WorkspaceArchiveUndoDeps,
): WorkspaceArchiveUndoController {
  const undoArchiveBusy = signal(false);
  const lastUndoArchive = signal<PendingUndoArchive | null>(null);
  const emitNotice = (message: string) => {
    if (deps.onNotice) {
      deps.onNotice(message);
    } else {
      setShellStatusBanner(message);
    }
  };

  const archiveWorkspace = async (ws: DirectoryWorkspaceView) => {
    if (deps.isViewingWorkspace(ws.hostId, ws.workspaceId)) {
      deps.leaveWorkspace();
      // Allow WorkspaceScreen to unmount and release Windows file/watcher handles before archiving.
      await new Promise((r) => setTimeout(r, ARCHIVE_UNMOUNT_HANDLE_RELEASE_MS));
    }
    const res = await runSafeArchiveWorkspaceFlow({
      hostId: ws.hostId,
      workspaceId: ws.workspaceId,
      workspaceName: ws.title ?? ws.displayName,
      onNotice: (notice) => {
        if (notice.undoWorkspace) {
          lastUndoArchive.set(notice.undoWorkspace);
        }
        emitNotice(notice.message);
      },
    });
    if (res.archived) {
      if (deps.isViewingWorkspace(ws.hostId, ws.workspaceId)) {
        deps.leaveWorkspace();
      }
      if (lastUndoArchive()?.workspaceId !== ws.workspaceId) {
        lastUndoArchive.set({
          hostId: ws.hostId,
          workspaceId: ws.workspaceId,
          name: ws.title ?? ws.displayName,
        });
      }
      await refreshDirectoryMirror();
    }
  };

  const undoLastArchive = async () => {
    const pending = lastUndoArchive();
    if (!pending || undoArchiveBusy()) return;
    undoArchiveBusy.set(true);
    let api: HostApi | null = null;
    try {
      api = HostRuntime.getApi(pending.hostId);
      await api.unarchiveWorkspace(pending.workspaceId);
      if (lastUndoArchive() === pending) lastUndoArchive.set(null);
      emitNotice(t("shell.archive.undoSuccess", { name: pending.name }));
      await refreshDirectoryMirror();
    } catch (err) {
      emitNotice(String(err));
    } finally {
      api?.dispose();
      undoArchiveBusy.set(false);
    }
  };

  return {
    lastUndoArchive,
    undoArchiveBusy,
    hasUndoArchive: () => lastUndoArchive() !== null && !undoArchiveBusy(),
    clear: () => lastUndoArchive.set(null),
    clearIfMatch: (hostId, workspaceId) => {
      const pending = lastUndoArchive();
      if (pending?.hostId === hostId && pending.workspaceId === workspaceId) {
        lastUndoArchive.set(null);
      }
    },
    archiveWorkspace,
    undoLastArchive,
  };
}

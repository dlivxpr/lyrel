/**
 * Debounced directory-tree watch controller for [`ExplorerSidebar`].
 *
 * Batches `lyrel.fs.directory.*` notifications over a 120ms debounce window,
 * refreshes only visible expanded directories overlapping the changed paths,
 * and guards against stale async responses on workspace/directory switch or unmount.
 */
import {
  loadExpandedDirectories,
  refreshCheckoutChanges,
  watchDirectoryTree,
} from "./explorer_service";
import { normalizeRelPath } from "./explorer_types";

export interface DirectoryWatchControllerOptions {
  readonly hostId: string;
  readonly serverId: string;
  readonly cwd: string;
  readonly getExpandedPaths: () => readonly string[];
  readonly debounceMs?: number;
}

/**
 * Starts watching `(hostId, cwd)` and returns a synchronous stop/cleanup function.
 */
export function startDirectoryWatchController(
  options: DirectoryWatchControllerOptions,
): () => void {
  const { hostId, serverId, cwd, getExpandedPaths, debounceMs = 120 } = options;
  let disposed = false;
  let timer: ReturnType<typeof setTimeout> | null = null;
  const pendingDirs = new Set<string>();
  let refreshSeq = 0;

  const flush = () => {
    timer = null;
    if (disposed) return;
    const changed = Array.from(pendingDirs);
    pendingDirs.clear();
    const seq = ++refreshSeq;
    const stale = () => disposed || seq !== refreshSeq;
    const visible = ["", ...getExpandedPaths().map(normalizeRelPath)];
    const targets = changed.length === 0
      ? visible
      : visible.filter((dir) =>
          changed.some(
            (c) =>
              c === dir ||
              (dir === "" && c === "") ||
              (dir !== "" && (c.startsWith(`${dir}/`) || dir.startsWith(`${c}/`))),
          ),
        );
    const dirsToRefresh = targets.length > 0 ? targets : [""];
    void Promise.all([
      loadExpandedDirectories(hostId, serverId, cwd, dirsToRefresh, stale),
      refreshCheckoutChanges(hostId, serverId, cwd, stale).catch(() => undefined),
    ]);
  };

  const stopWatch = watchDirectoryTree({
    hostId,
    cwd,
    onDirectoriesChanged: (affected) => {
      if (disposed) return;
      for (const d of affected) {
        pendingDirs.add(normalizeRelPath(d));
      }
      if (timer !== null) {
        clearTimeout(timer);
      }
      timer = setTimeout(flush, debounceMs);
    },
  });

  return () => {
    disposed = true;
    refreshSeq += 1;
    if (timer !== null) {
      clearTimeout(timer);
      timer = null;
    }
    pendingDirs.clear();
    stopWatch();
  };
}

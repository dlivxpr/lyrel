import { cleanup, Clipboard, computed, effect, linkedSignal, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { HostRuntime, type FileDownloadTokenDto, type FsEntryDto } from "lyrel-native";
import {
  getExplorerTreeState,
  setExplorerExpanded,
  setExplorerFilterQuery,
  setExplorerSelectedPath,
  setExplorerShowHidden,
  setExplorerSortMode,
} from "../store/code_review_store";
import {
  getWorkspaceTabs,
  openWorkspaceTab,
} from "../store/editor_buffers_store";
import {
  getDirectoryListing,
  getGitStatus,
} from "../store/repository_surface_store";
import {
  AlertDialog,
  Badge,
  Button,
  Empty,
  Icon,
  IconButton,
  Input,
  Select,
  Surface,
  Tab,
  Tabs,
} from "../ui";
import { startDirectoryWatchController } from "./directory_watch_controller";
import { ExplorerChangesTab } from "./ExplorerChangesTab";
import { ExplorerCommitsTab } from "./ExplorerCommitsTab";
import {
  EntryNameDialog,
  UploadFileDialog,
  type EntryDialogMode,
} from "./ExplorerEntryDialogs";
import { ExplorerFilesTab } from "./ExplorerFilesTab";
import {
  createExplorerEntry,
  deleteExplorerEntry,
  discardExplorerPaths,
  duplicateExplorerEntry,
  listExplorerCommits,
  loadCommitFileDiff,
  loadDirectoryListing,
  loadExpandedDirectories,
  refreshCheckoutChanges,
  renameExplorerEntry,
  requestExplorerDownload,
  stageExplorerPaths,
  unstageExplorerPaths,
  uploadExplorerFile,
} from "./explorer_service";
import {
  baseName,
  buildChangesTreeGroups,
  buildChangesTreeItems,
  buildExplorerDiffTab,
  buildExplorerFileTab,
  buildFileTreeItems,
  joinRelPath,
  normalizeRelPath,
  parentRelPath,
  parseCheckoutStatus,
  type ChangeGroupId,
  type CommitSummaryView,
  type ExplorerSortMode,
} from "./explorer_types";
import {
  joinAbsPath,
  openWithDefaultApplication,
  readExternalTargetProjection,
  revealWithDefaultFileManager,
} from "../editor";

export type ExplorerTabMode = "files" | "changes" | "commits";

export interface ExplorerSidebarProps {
  /** Active host identifier owning the RPC connection. */
  hostId: string;
  /** Canonical server ID used for `(serverId, cwd)` directory-backed keys. */
  serverId: string;
  /** Owning workspace ID used strictly for `workspaceId` UI/tree/tab state. */
  workspaceId: string;
  /** Normalized repository/workspace working directory. */
  cwd: string;
  /** Density & behavior mode (`"desktop"` default, `"mobile"` for right panel / Sheet tab). */
  mode?: "desktop" | "mobile";
  /** Optional initial tab (`"files"` | `"changes"` | `"commits"`). */
  defaultTab?: ExplorerTabMode;
  /** Optional controlled active tab when outer chrome owns the segmented switcher. */
  activeTab?: ExplorerTabMode;
  /** Callback when tab changes (used alongside controlled `activeTab`). */
  onTabChange?: (tab: ExplorerTabMode) => void;
  /** Hides the inner Files/Changes/Commits segmented tabs when outer side-pane chrome provides them. */
  hideModeTabs?: boolean;
  /** Optional reduced-motion override for tests and previews. */
  reducedMotion?: boolean;
  /** Optional stable test identifier prefix. */
  testID?: string;
  /** Optional layout-only classes. */
  class?: string;
  /** Fired when a file is opened (single press preview vs double press/Enter pin). */
  onOpenFile?: (event: { path: string; pinned: boolean }) => void;
  /** Fired when a changed file diff is opened. */
  onOpenDiff?: (event: { path: string; section: ChangeGroupId; pinned: boolean }) => void;
  /** Fired when a commit in the Commits tab is opened. */
  onOpenCommitDiff?: (event: { sha: string; subject: string }) => void;
  /** Desktop only: pops the Explorer sidebar out into a separate **Side pane**. */
  onPopOutSidePane?: () => void;
  /** Fired when the user clicks "Resolve with Agent" on a merge conflict banner. */
  onRequestResolveConflicts?: (files: string[]) => void;
  /** Fired when a download token is issued for a file. */
  onDownloadReady?: (event: { path: string; token: FileDownloadTokenDto }) => void;
  /** Fired when user chooses "Add to chat" to inject `@path` into the active Composer. */
  onAddToChat?: (event: { path: string; kind: "file" | "directory" }) => void;
  /** Optional notice callback for non-blocking feedback (e.g. shell status banner). */
  onNotice?: (message: string) => void;
}

function collectEntriesByDir(
  serverId: string,
  cwd: string,
  expandedPaths: readonly string[],
): Record<string, readonly FsEntryDto[]> {
  const out: Record<string, readonly FsEntryDto[]> = {};
  const entryMeta = new Map<string, FsEntryDto>();
  const queue = [""];
  const visited = new Set<string>();
  const expandedSet = new Set(expandedPaths.map(normalizeRelPath));

  while (queue.length > 0) {
    const dir = queue.shift()!;
    if (visited.has(dir)) continue;
    visited.add(dir);
    const snap = getDirectoryListing(serverId, cwd, dir);
    if (!snap) continue;
    out[dir] = snap.entries;
    for (const entry of snap.entries) {
      const rel = normalizeRelPath(entry.path || joinRelPath(dir, entry.name));
      entryMeta.set(rel, entry);
      if (
        entry.kind === "directory" &&
        (expandedSet.has(rel) || getDirectoryListing(serverId, cwd, rel) !== null)
      ) {
        queue.push(rel);
      }
    }
  }
  return out;
}

function lookupEntryKind(
  serverId: string,
  cwd: string,
  relPath: string,
): "file" | "directory" {
  const norm = normalizeRelPath(relPath);
  if (!norm) return "directory";
  const parent = parentRelPath(norm);
  const snap = getDirectoryListing(serverId, cwd, parent);
  if (!snap) return "file";
  const found = snap.entries.find(
    (e) => normalizeRelPath(e.path || joinRelPath(parent, e.name)) === norm,
  );
  return found?.kind === "directory" ? "directory" : "file";
}

function changeGroupLabel(id: ChangeGroupId): string {
  switch (id) {
    case "conflicts":
      return t("explorer.changes.groupConflicts");
    case "staged":
      return t("explorer.changes.groupStaged");
    case "unstaged":
      return t("explorer.changes.groupUnstaged");
    case "untracked":
      return t("explorer.changes.groupUntracked");
  }
}

/**
 * Cross-platform **Explorer sidebar** combining dual `Files` & `Changes` virtualized
 * `Tree` views with strict dual-keying:
 * - Directory listings & Git status keyed by `(serverId, cwd)`
 * - Expanded paths, selected node, filter query & open Tabs keyed by `workspaceId`
 */
export function ExplorerSidebar(props: ExplorerSidebarProps): JSX.Element {
  const activeTab = signal<ExplorerTabMode>(props.defaultTab ?? "files");
  const currentTab = (): ExplorerTabMode => props.activeTab ?? activeTab();
  const loading = signal(false);
  const errorMsg = signal<string | null>(null);
  const busyPath = signal<string | null>(null);
  const statusNotice = linkedSignal<string | null>(() => {
    void props.workspaceId;
    return null;
  });
  const previewingPath = linkedSignal<string | null>(() => {
    void props.workspaceId;
    return null;
  });

  const entryDialogOpen = signal(false);
  const entryDialogMode = signal<EntryDialogMode>("newFile");
  const entryDialogTarget = signal("");
  const entryDialogInitial = signal("");
  const entryDialogPending = signal(false);
  const entryDialogError = signal<string | null>(null);

  const uploadDialogOpen = signal(false);
  const uploadDialogPending = signal(false);
  const uploadDialogError = signal<string | null>(null);

  const commits = signal<CommitSummaryView[]>([]);
  const commitsLoading = signal(false);
  const commitsError = signal<string | null>(null);
  const selectedCommitSha = signal<string | null>(null);
  const selectedCommitDiff = signal<string | null>(null);
  const selectedCommitDiffLoading = signal(false);

  let loadGeneration = 0;
  let commitsGeneration = 0;
  let sidebarDisposed = false;
  cleanup(() => {
    sidebarDisposed = true;
  });

  const isMobile = () => props.mode === "mobile";
  const btnSize = () => (isMobile() ? "md" : "sm");
  const rootId = () => props.testID ?? "explorer-sidebar";

  const expandedPaths = computed(
    () => getExplorerTreeState(props.workspaceId).expandedPaths as string[],
  );
  const selectedPath = computed(
    () => getExplorerTreeState(props.workspaceId).selectedPath,
  );
  const filterQuery = computed(
    () => getExplorerTreeState(props.workspaceId).filterQuery,
  );
  const filterDraft = linkedSignal(() => filterQuery());
  const sortMode = computed(
    () => getExplorerTreeState(props.workspaceId).sortMode,
  );
  const showHidden = computed(
    () => getExplorerTreeState(props.workspaceId).showHidden,
  );
  const treeState = () => ({
    expandedPaths: expandedPaths(),
    selectedPath: selectedPath(),
    filterQuery: filterQuery(),
    sortMode: sortMode(),
    showHidden: showHidden(),
  });
  const entriesByDir = computed(() =>
    collectEntriesByDir(props.serverId, props.cwd, expandedPaths()),
  );
  const fileTreeItems = computed(() =>
    buildFileTreeItems(entriesByDir(), expandedPaths(), filterQuery(), {
      sortMode: sortMode(),
      showHidden: showHidden(),
    }),
  );
  const showFilesSpinner = computed(() => loading() && fileTreeItems().length === 0);
  const filesSurfaceMode = computed<"empty-cwd" | "files" | "changes" | "commits">(() => {
    if (!props.cwd) return "empty-cwd";
    return currentTab();
  });

  const checkoutStatus = computed(() =>
    parseCheckoutStatus(getGitStatus(props.serverId, props.cwd)),
  );
  const changeGroups = computed(() =>
    buildChangesTreeGroups(checkoutStatus(), filterQuery()),
  );
  const changeTreeItems = computed(() =>
    buildChangesTreeItems(checkoutStatus(), filterQuery(), changeGroupLabel),
  );
  const totalChangesCount = () => {
    const s = checkoutStatus();
    return s.files.length;
  };
  const expandedChangeGroups = signal<string[]>([
    "group:conflicts",
    "group:staged",
    "group:unstaged",
    "group:untracked",
  ]);

  const emitNotice = (msg: string, options?: { keepPreview?: boolean }) => {
    if (!options?.keepPreview && previewingPath() !== null) {
      previewingPath.set(null);
    }
    statusNotice.set(msg);
    props.onNotice?.(msg);
  };

  const canUseNativePathActions = (): boolean => {
    const host = HostRuntime.listHosts().find((entry) => entry.hostId === props.hostId);
    return (
      Boolean(host) &&
      host!.state === "connected" &&
      (host!.transport === "localIpc" || host!.transport === "directWs")
    );
  };

  const runNativePathAction = async (
    relPath: string,
    action: "open" | "reveal",
  ): Promise<void> => {
    if (!canUseNativePathActions()) {
      emitNotice(t("workspaceHeader.externalTargetsUnavailable"));
      return;
    }
    const absPath = joinAbsPath(props.cwd, normalizeRelPath(relPath));
    try {
      const opened = action === "open"
        ? await openWithDefaultApplication(props.hostId, absPath)
        : await revealWithDefaultFileManager(props.hostId, absPath);
      if (!opened) emitNotice(t("workspaceHeader.externalTargetsUnavailable"));
    } catch (error) {
      emitNotice(`${t("workspaceHeader.externalTargetsUnavailable")} ${String(error)}`);
    }
  };

  const refreshCommits = async () => {
    if (!props.hostId || !props.cwd) return;
    const gen = ++commitsGeneration;
    const stale = () => gen !== commitsGeneration;
    commitsLoading.set(true);
    commitsError.set(null);
    try {
      const list = await listExplorerCommits(props.hostId, props.cwd);
      if (!stale()) {
        commits.set(list);
      }
    } catch (err) {
      if (!stale()) {
        commitsError.set(String(err));
      }
    } finally {
      if (!stale()) {
        commitsLoading.set(false);
      }
    }
  };

  const refreshAll = async () => {
    if (!props.hostId || !props.cwd) return;
    const gen = ++loadGeneration;
    const stale = () => gen !== loadGeneration;
    loading.set(true);
    errorMsg.set(null);
    try {
      await Promise.all([
        loadExpandedDirectories(
          props.hostId,
          props.serverId,
          props.cwd,
          treeState().expandedPaths,
          stale,
        ),
        refreshCheckoutChanges(props.hostId, props.serverId, props.cwd, stale),
        currentTab() === "commits" ? refreshCommits() : Promise.resolve(),
      ]);
    } catch (err) {
      if (!stale()) {
        errorMsg.set(String(err));
      }
    } finally {
      if (!stale()) {
        loading.set(false);
      }
    }
  };

  const handleSelectCommit = async (commit: CommitSummaryView) => {
    if (props.onOpenCommitDiff) {
      props.onOpenCommitDiff({ sha: commit.sha, subject: commit.subject });
      return;
    }
    if (selectedCommitSha() === commit.sha) {
      selectedCommitSha.set(null);
      selectedCommitDiff.set(null);
      return;
    }
    selectedCommitSha.set(commit.sha);
    selectedCommitDiff.set(null);
    selectedCommitDiffLoading.set(true);
    try {
      const res = await loadCommitFileDiff(props.hostId, props.cwd, commit.sha);
      if (selectedCommitSha() === commit.sha) {
        selectedCommitDiff.set(
          res.diff ||
            (res.skippedBinary
              ? t("workspace.git.diff.binaryFile")
              : t("workspace.git.diff.commits.fileDiffEmpty")),
        );
      }
    } catch (err) {
      if (selectedCommitSha() === commit.sha) {
        selectedCommitDiff.set(t("workspace.git.diff.commits.fileDiffError") + `: ${String(err)}`);
      }
    } finally {
      if (selectedCommitSha() === commit.sha) {
        selectedCommitDiffLoading.set(false);
      }
    }
  };

  const copyToClipboard = async (value: string, label: string) => {
    try {
      await Clipboard.writeText(value);
      emitNotice(`${label}: ${value}`);
    } catch (err) {
      errorMsg.set(String(err));
    }
  };

  const externalProjection = () => readExternalTargetProjection();

  const revealTargetLabel = (): string => {
    const proj = externalProjection();
    const match = proj.registry.find(
      (item) => item.kind === "fileManager" && item.platform === proj.platform,
    );
    if (match) {
      return t("workspace.fileActions.revealIn", { target: match.label });
    }
    return t("workspaceHeader.showInFileManager");
  };

  // Re-fetch when hostId, serverId, cwd, or workspaceId changes.
  // Deferred to a microtask so `loading`/`errorMsg` writes happen outside the effect graph run.
  effect(() => {
    const hostId = props.hostId;
    const _serverId = props.serverId;
    const cwd = props.cwd;
    const _wsId = props.workspaceId;
    if (!hostId || !cwd) return;
    let cancelled = false;
    void Promise.resolve().then(() => {
      if (!cancelled) void refreshAll();
    });
    return () => {
      cancelled = true;
    };
  });

  // Subscribe to live directory-tree changes (`lyrel.fs.directory.*`) with debounced
  // refresh of visible expanded directories and Git status.
  effect(() => {
    const hostId = props.hostId;
    const serverId = props.serverId;
    const cwd = props.cwd;
    if (!hostId || !cwd) return;
    return startDirectoryWatchController({
      hostId,
      serverId,
      cwd,
      getExpandedPaths: () => treeState().expandedPaths,
    });
  });

  // Clear the preview banner automatically once a previewed file is promoted to
  // pinned (via editing or double-clicking in EditorPanel) or closed/replaced.
  effect(() => {
    const path = previewingPath();
    if (!path || isMobile()) return;
    const tabs = getWorkspaceTabs(props.workspaceId);
    const match = tabs.find(
      (tab) => tab.kind === "file" && normalizeRelPath(tab.path ?? "") === path,
    );
    if (!match || match.pinned) {
      const expectedNotice = t("explorer.files.previewOpened", { path });
      queueMicrotask(() => {
        if (sidebarDisposed) return;
        if (previewingPath() === path) {
          previewingPath.set(null);
        }
        if (statusNotice() === expectedNotice) {
          statusNotice.set(null);
        }
      });
    }
  });

  const handleOpenFile = (relPath: string, pinned: boolean) => {
    const norm = normalizeRelPath(relPath);
    if (!norm) return;
    setExplorerSelectedPath(props.workspaceId, norm);
    if (!isMobile()) {
      openWorkspaceTab(props.workspaceId, buildExplorerFileTab(norm, pinned));
    }
    const isStillPreview =
      !pinned &&
      (isMobile() ||
        !getWorkspaceTabs(props.workspaceId).some(
          (tab) =>
            tab.kind === "file" &&
            normalizeRelPath(tab.path ?? "") === norm &&
            tab.pinned,
        ));
    if (isStillPreview) {
      previewingPath.set(norm);
      emitNotice(t("explorer.files.previewOpened", { path: norm }), {
        keepPreview: true,
      });
    } else {
      previewingPath.set(null);
      emitNotice(t("explorer.files.pinnedOpened", { path: norm }));
    }
    props.onOpenFile?.({ path: norm, pinned });
  };

  const handleOpenDiff = (relPath: string, section: ChangeGroupId, pinned: boolean) => {
    const norm = normalizeRelPath(relPath);
    if (!norm) return;
    setExplorerSelectedPath(props.workspaceId, norm);
    if (!isMobile()) {
      openWorkspaceTab(props.workspaceId, buildExplorerDiffTab(norm, section, pinned));
    }
    emitNotice(
      pinned
        ? t("explorer.changes.diffPinnedOpened", { path: norm })
        : t("explorer.changes.diffPreviewOpened", { path: norm }),
    );
    props.onOpenDiff?.({ path: norm, section, pinned });
  };

  const openEntryDialog = (
    mode: EntryDialogMode,
    targetPath: string,
    initialValue = "",
  ) => {
    entryDialogMode.set(mode);
    entryDialogTarget.set(normalizeRelPath(targetPath));
    entryDialogInitial.set(initialValue);
    entryDialogError.set(null);
    entryDialogOpen.set(true);
  };

  const handleEntryDialogSubmit = async (name: string) => {
    entryDialogPending.set(true);
    entryDialogError.set(null);
    try {
      const mode = entryDialogMode();
      const target = entryDialogTarget();
      if (mode === "newFile") {
        await createExplorerEntry(props.hostId, props.serverId, props.cwd, target, name, "file");
        if (target) setExplorerExpanded(props.workspaceId, target, true);
      } else if (mode === "newFolder") {
        await createExplorerEntry(
          props.hostId,
          props.serverId,
          props.cwd,
          target,
          name,
          "directory",
        );
        if (target) setExplorerExpanded(props.workspaceId, target, true);
      } else {
        await renameExplorerEntry(props.hostId, props.serverId, props.cwd, target, name);
      }
      entryDialogOpen.set(false);
    } catch (err) {
      entryDialogError.set(String(err));
    } finally {
      entryDialogPending.set(false);
    }
  };

  const handleDuplicateEntry = async (relPath: string) => {
    busyPath.set(relPath);
    errorMsg.set(null);
    try {
      await duplicateExplorerEntry(props.hostId, props.serverId, props.cwd, relPath);
    } catch (err) {
      errorMsg.set(String(err));
    } finally {
      busyPath.set(null);
    }
  };

  const handleDeleteEntry = async (relPath: string) => {
    const name = baseName(relPath) || relPath;
    const result = await AlertDialog.show({
      title: t("explorer.dialogs.deleteTitle", { name }),
      description: t("explorer.dialogs.deleteMessage", { path: relPath }),
      actions: [
        { id: "cancel", label: t("explorer.dialogs.cancel"), role: "cancel" },
        { id: "delete", label: t("explorer.dialogs.deleteConfirm"), role: "destructive" },
      ],
    });
    if (result.action !== "delete") return;
    busyPath.set(relPath);
    errorMsg.set(null);
    try {
      await deleteExplorerEntry(props.hostId, props.serverId, props.cwd, relPath);
      if (treeState().selectedPath === normalizeRelPath(relPath)) {
        setExplorerSelectedPath(props.workspaceId, null);
      }
    } catch (err) {
      errorMsg.set(String(err));
    } finally {
      busyPath.set(null);
    }
  };

  const handleDownloadEntry = async (relPath: string) => {
    busyPath.set(relPath);
    errorMsg.set(null);
    try {
      const token = await requestExplorerDownload(props.hostId, props.cwd, relPath);
      emitNotice(t("explorer.files.downloadReady", { path: relPath }));
      props.onDownloadReady?.({ path: relPath, token });
    } catch (err) {
      errorMsg.set(String(err));
    } finally {
      busyPath.set(null);
    }
  };

  const handleUploadSubmit = async (
    fileName: string,
    mimeType: string,
    bytes: Uint8Array,
  ) => {
    uploadDialogPending.set(true);
    uploadDialogError.set(null);
    try {
      const res = await uploadExplorerFile(props.hostId, fileName, mimeType, bytes);
      uploadDialogOpen.set(false);
      emitNotice(
        t("explorer.files.uploadSuccess", {
          name: res.fileName,
          bytes: res.size,
        }),
      );
    } catch (err) {
      uploadDialogError.set(String(err));
    } finally {
      uploadDialogPending.set(false);
    }
  };

  const handleStage = async (paths: string[]) => {
    if (paths.length === 0) return;
    busyPath.set(paths[0]);
    errorMsg.set(null);
    try {
      await stageExplorerPaths(props.hostId, props.serverId, props.cwd, paths);
      emitNotice(t("explorer.changes.stagedDone", { path: paths.join(", ") }));
    } catch (err) {
      errorMsg.set(String(err));
    } finally {
      busyPath.set(null);
    }
  };

  const handleUnstage = async (paths: string[]) => {
    if (paths.length === 0) return;
    busyPath.set(paths[0]);
    errorMsg.set(null);
    try {
      await unstageExplorerPaths(props.hostId, props.serverId, props.cwd, paths);
      emitNotice(t("explorer.changes.unstagedDone", { path: paths.join(", ") }));
    } catch (err) {
      errorMsg.set(String(err));
    } finally {
      busyPath.set(null);
    }
  };

  const handleDiscard = async (relPath: string) => {
    const name = baseName(relPath) || relPath;
    const result = await AlertDialog.show({
      title: t("explorer.dialogs.discardTitle", { name }),
      description: t("explorer.dialogs.discardMessage", { path: relPath }),
      actions: [
        { id: "cancel", label: t("explorer.dialogs.cancel"), role: "cancel" },
        { id: "discard", label: t("explorer.dialogs.discardConfirm"), role: "destructive" },
      ],
    });
    if (result.action !== "discard") return;
    busyPath.set(relPath);
    errorMsg.set(null);
    try {
      await discardExplorerPaths(props.hostId, props.serverId, props.cwd, [relPath]);
      emitNotice(t("explorer.changes.discardedDone", { path: relPath }));
    } catch (err) {
      errorMsg.set(String(err));
    } finally {
      busyPath.set(null);
    }
  };

  return (
    <View
      testID={rootId()}
      class={`flex-1 gap-1.5 bg-sidebar p-2 text-sidebar-foreground ${props.class ?? ""}`}
    >
      {/* Row 1: Compact Paseo sort dropdown + action icons */}
      <View class="flex-row items-center justify-between gap-1.5 px-0.5">
        <View class="min-w-0 flex-row items-center gap-1.5">
          <Select
            testID={`${rootId()}-sort-select`}
            variant="ghost"
            size={btnSize()}
            value={sortMode()}
            accessibilityLabel={t("explorer.files.sortLabel")}
            items={[
              { value: "name", title: t("explorer.files.sortName") },
              { value: "modified", title: t("explorer.files.sortModified") },
              { value: "size", title: t("explorer.files.sortSize") },
            ]}
            onChange={({ value }) => {
              if (value === "name" || value === "modified" || value === "size") {
                setExplorerSortMode(props.workspaceId, value as ExplorerSortMode);
              }
            }}
          />
          {() =>
            checkoutStatus().hasConflicts ? (
              <Badge
                testID={`${rootId()}-header-conflict-badge`}
                variant="destructive"
                size="sm"
              >
                {String(checkoutStatus().conflictFiles.length)}
              </Badge>
            ) : null
          }
        </View>
        <View class="flex-row items-center gap-0.5">
          <IconButton
            testID={`${rootId()}-new-file-btn`}
            icon="file-plus"
            size={btnSize()}
            variant="ghost"
            accessibilityLabel={t("explorer.files.newFile")}
            onPress={() => {
              const sel = treeState().selectedPath;
              const parent =
                sel && lookupEntryKind(props.serverId, props.cwd, sel) === "directory"
                  ? sel
                  : sel
                    ? parentRelPath(sel)
                    : "";
              openEntryDialog("newFile", parent);
            }}
          />
          <IconButton
            testID={`${rootId()}-new-folder-btn`}
            icon="folder-plus"
            size={btnSize()}
            variant="ghost"
            accessibilityLabel={t("explorer.files.newFolder")}
            onPress={() => {
              const sel = treeState().selectedPath;
              const parent =
                sel && lookupEntryKind(props.serverId, props.cwd, sel) === "directory"
                  ? sel
                  : sel
                    ? parentRelPath(sel)
                    : "";
              openEntryDialog("newFolder", parent);
            }}
          />
          <IconButton
            testID={`${rootId()}-show-hidden-toggle`}
            icon={showHidden() ? "eye" : "eye-off"}
            size={btnSize()}
            variant="ghost"
            selected={showHidden()}
            accessibilityLabel={t("explorer.files.showHidden")}
            onPress={() => setExplorerShowHidden(props.workspaceId, !showHidden())}
          />
          <IconButton
            testID={`${rootId()}-refresh-btn`}
            icon="rotate-cw"
            size={btnSize()}
            variant="ghost"
            disabled={loading() || commitsLoading()}
            accessibilityLabel={t("explorer.refresh")}
            onPress={() => void refreshAll()}
          />
          {!isMobile() && props.onPopOutSidePane ? (
            <IconButton
              testID={`${rootId()}-popout-btn`}
              icon="external-link"
              size="sm"
              variant="ghost"
              accessibilityLabel={t("explorer.popOutSidePane")}
              onPress={() => props.onPopOutSidePane?.()}
            />
          ) : null}
        </View>
      </View>

      {/* Row 2: Paseo-style rounded search filter with leading magnifying glass */}
      <View class="flex-row items-center gap-1.5 rounded-md border border-border/70 bg-surface-1 px-2 py-0.5">
        <Icon name="search" size="xs" tone="muted-foreground" />
        <Input
          testID={`${rootId()}-filter-input`}
          class="min-w-0 flex-1 border-0 bg-transparent px-0 shadow-none"
          size={btnSize()}
          value={filterDraft()}
          placeholder={t("explorer.searchPlaceholder")}
          accessibilityLabel={t("explorer.searchLabel")}
          onChange={({ value }) => {
            filterDraft.set(value);
            setExplorerFilterQuery(props.workspaceId, value);
          }}
        />
        {() =>
          filterDraft().length > 0 ? (
            <IconButton
              testID={`${rootId()}-filter-clear-btn`}
              icon="x"
              size={btnSize()}
              variant="ghost"
              accessibilityLabel={t("explorer.clearSearch")}
              onPress={() => {
                filterDraft.set("");
                setExplorerFilterQuery(props.workspaceId, "");
              }}
            />
          ) : null
        }
      </View>

      {/* Files / Changes / Commits segmented tabs (hidden when outer side-pane provides them) */}
      {() =>
        props.hideModeTabs ? null : (
      <Tabs
        testID={`${rootId()}-tabs`}
        variant="pill"
        size={btnSize()}
        value={currentTab()}
        accessibilityLabel={t("explorer.tabs.label")}
        onChange={({ value }) => {
          if (value === "files" || value === "changes" || value === "commits") {
            activeTab.set(value);
            props.onTabChange?.(value);
            if (value === "commits" && commits().length === 0 && !commitsLoading()) {
              void refreshCommits();
            }
          }
        }}
      >
        <Tab
          testID={`${rootId()}-tab-files`}
          value="files"
          class="flex-1"
        >
          {t("explorer.tabs.files")}
        </Tab>
        <Tab
          testID={`${rootId()}-tab-changes`}
          value="changes"
          class="flex-1"
        >
          <View class="flex-row items-center gap-1.5">
            <Text class="text-xs font-medium text-foreground">
              {t("explorer.tabs.changes")}
            </Text>
            {() =>
              totalChangesCount() > 0 ? (
                <Badge
                  testID={`${rootId()}-changes-total-badge`}
                  variant={checkoutStatus().hasConflicts ? "destructive" : "secondary"}
                  size="sm"
                >
                  {String(totalChangesCount())}
                </Badge>
              ) : null
            }
          </View>
        </Tab>
        <Tab
          testID={`${rootId()}-tab-commits`}
          value="commits"
          class="flex-1"
        >
          <View class="flex-row items-center gap-1">
            <Text class="text-xs font-medium text-foreground">
              {t("workspace.git.diff.commits.title")}
            </Text>
            {() =>
              commits().length > 0 ? (
                <Badge
                  testID={`${rootId()}-commits-total-badge`}
                  variant="secondary"
                  size="sm"
                >
                  {String(commits().length)}
                </Badge>
              ) : null
            }
          </View>
        </Tab>
      </Tabs>
        )
      }
      <View class="shrink-0">
        {() => {
          const err = errorMsg();
          if (!err) return null;
          return (
            <Surface
              testID={`${rootId()}-error-banner`}
              variant="muted"
              class="flex-row items-center justify-between gap-2 border border-destructive/40 p-2"
            >
              <Text class="min-w-0 flex-1 text-xs text-destructive">
                {t("explorer.errorPrefix", { error: err })}
              </Text>
              <Button
                testID={`${rootId()}-retry-btn`}
                variant="outline"
                size="sm"
                onPress={() => void refreshAll()}
              >
                {t("explorer.retry")}
              </Button>
            </Surface>
          );
        }}
      </View>

      <View class="shrink-0">
        {() =>
          statusNotice() ? (
            <View
              testID={`${rootId()}-notice`}
              class="flex-row items-center justify-between gap-1 rounded-(--radius) bg-muted px-2 py-1"
            >
              <Text class="min-w-0 flex-1 text-xs text-muted-foreground">
                {statusNotice()}
              </Text>
              <IconButton
                icon="x"
                size="sm"
                variant="ghost"
                accessibilityLabel={t("ui.dismiss")}
                onPress={() => {
                  previewingPath.set(null);
                  statusNotice.set(null);
                }}
              />
            </View>
          ) : null
        }
      </View>

      {() => {
        const mode = filesSurfaceMode();
        if (mode === "empty-cwd") {
          return (
            <View class="flex-1 items-center justify-center p-4">
              <Empty
                icon="folder"
                title={t("explorer.noWorkspaceTitle")}
                description={t("explorer.noWorkspaceDesc")}
              />
            </View>
          );
        }
        if (mode === "files") {
          return (
            <ExplorerFilesTab
              rootId={rootId}
              cwd={props.cwd}
              isMobile={isMobile}
              showSpinner={showFilesSpinner}
              items={fileTreeItems}
              expandedPaths={expandedPaths}
              selectedPath={selectedPath}
              reducedMotion={props.reducedMotion}
              editors={() => externalProjection().editors}
              canUseNativePathActions={canUseNativePathActions}
              revealTargetLabel={revealTargetLabel}
              hasAddToChat={Boolean(props.onAddToChat)}
              lookupEntryKind={(relPath) => lookupEntryKind(props.serverId, props.cwd, relPath)}
              onExpandedChange={(expanded) => {
                const prev = expandedPaths();
                const prevSet = new Set(prev.map(normalizeRelPath));
                const nextSet = new Set(expanded.map(normalizeRelPath));
                for (const oldPath of prevSet) {
                  if (!nextSet.has(oldPath)) {
                    setExplorerExpanded(props.workspaceId, oldPath, false);
                  }
                }
                for (const newPath of nextSet) {
                  if (!prevSet.has(newPath)) {
                    setExplorerExpanded(props.workspaceId, newPath, true);
                    if (!getDirectoryListing(props.serverId, props.cwd, newPath)) {
                      void loadDirectoryListing(
                        props.hostId,
                        props.serverId,
                        props.cwd,
                        newPath,
                      ).catch((err) => errorMsg.set(String(err)));
                    }
                  }
                }
              }}
              onSelectedChange={(selected) => setExplorerSelectedPath(props.workspaceId, selected)}
              onOpenFile={handleOpenFile}
              onNewFile={(parentPath) => openEntryDialog("newFile", parentPath)}
              onNewFolder={(parentPath) => openEntryDialog("newFolder", parentPath)}
              onAddToChat={props.onAddToChat}
              onCopyPath={(value, label) => void copyToClipboard(value, label)}
              onNativePathAction={(relPath, action) => void runNativePathAction(relPath, action)}
              onDownload={(relPath) => void handleDownloadEntry(relPath)}
              onOpenUpload={() => {
                uploadDialogError.set(null);
                uploadDialogOpen.set(true);
              }}
              onRename={(relPath, label) => openEntryDialog("rename", relPath, label)}
              onDuplicate={(relPath) => void handleDuplicateEntry(relPath)}
              onDelete={(relPath) => void handleDeleteEntry(relPath)}
            />
          );
        }
        if (mode === "changes") {
          return (
            <ExplorerChangesTab
              rootId={rootId}
              isMobile={isMobile}
              checkoutStatus={checkoutStatus}
              changeGroups={changeGroups}
              items={changeTreeItems}
              expandedGroups={expandedChangeGroups}
              selectedPath={() => treeState().selectedPath}
              filterQuery={() => treeState().filterQuery}
              busyPath={busyPath}
              hasResolveConflicts={Boolean(props.onRequestResolveConflicts)}
              reducedMotion={props.reducedMotion}
              changeGroupLabel={changeGroupLabel}
              onExpandedChange={(expanded) => expandedChangeGroups.set(expanded)}
              onSelectedChange={(selected) => setExplorerSelectedPath(props.workspaceId, selected)}
              onOpenDiff={handleOpenDiff}
              onStage={(paths) => void handleStage(paths)}
              onUnstage={(paths) => void handleUnstage(paths)}
              onDiscard={(relPath) => void handleDiscard(relPath)}
              onRequestResolveConflicts={props.onRequestResolveConflicts}
            />
          );
        }
        return (
          <ExplorerCommitsTab
            rootId={rootId}
            commits={commits}
            loading={commitsLoading}
            error={commitsError}
            filterQuery={filterQuery}
            selectedCommitSha={selectedCommitSha}
            selectedCommitDiff={selectedCommitDiff}
            selectedCommitDiffLoading={selectedCommitDiffLoading}
            onRetry={() => void refreshCommits()}
            onSelectCommit={(commit) => void handleSelectCommit(commit)}
          />
        );
      }}

      <EntryNameDialog
        open={entryDialogOpen()}
        mode={entryDialogMode()}
        targetPath={entryDialogTarget()}
        initialValue={entryDialogInitial()}
        pending={entryDialogPending()}
        error={entryDialogError()}
        onOpenChange={(open) => entryDialogOpen.set(open)}
        onSubmit={(name) => void handleEntryDialogSubmit(name)}
      />

      <UploadFileDialog
        open={uploadDialogOpen()}
        pending={uploadDialogPending()}
        error={uploadDialogError()}
        onOpenChange={(open) => uploadDialogOpen.set(open)}
        onSubmit={(name, mime, bytes) => void handleUploadSubmit(name, mime, bytes)}
      />
    </View>
  );
}

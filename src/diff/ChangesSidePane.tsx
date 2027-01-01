import {
  cleanup,
  Clipboard,
  computed,
  effect,
  reduceMotion,
  Scroll,
  signal,
  Text,
  View,
  type JSX,
} from "nsh";
import { t } from "nsh/i18n";
import { HostRuntime } from "lyrel-native";
import { subscribeCheckoutChanges } from "../components/directory_state";
import {
  discardExplorerPaths,
  formatRelativeCommitTime,
  listExplorerCommits,
  parseCheckoutStatus,
  refreshCheckoutChanges,
  stageExplorerPaths,
  unstageExplorerPaths,
  type ChangeGroupId,
  type CommitSummaryView,
} from "../explorer";
import { normalizeGitRelPath, parseBranchSuggestions } from "../editor/git_utils";
import {
  getActiveDiffCompareKey,
  getDiffCompareOverride,
  getGitDiff,
  getGitStatus,
  normalizeSurfaceCwd,
  setActiveDiffScope,
  setDiffFocusTarget,
  setGitDiff,
} from "../store";
import {
  buildChangedFilesTree,
  changedFilesTreeToEntries,
  collectChangedDirIds,
  compressSingleChildChains,
  indexChangedFilesTree,
  resolvePrimaryChangeGroup,
  type ChangedFileNodeInput,
  type ChangedFilesTreeDirNode,
} from "./changed_files_tree";
import { computeSnapshotTotals, normalizeDiffPath } from "./diff_projection";
import {
  AlertDialog,
  Badge,
  Button,
  ContextMenu,
  Empty,
  FileIcon,
  Icon,
  IconButton,
  Input,
  MenuItem,
  MenuSeparator,
  Select,
  Surface,
  Tree,
  type TreeEntry,
  type TreeItem,
} from "../ui";

export type ChangesCompareScope = "all" | "uncommitted" | "committed";

export interface ChangesSidePaneProps {
  /** Target host ID owning the daemon connection. */
  readonly hostId: string;
  /** Daemon `serverId` for `(serverId, cwd)` directory-backed Git status caching. */
  readonly serverId: string;
  /** Repository working directory path. */
  readonly cwd: string;
  /** Owning **Workspace** ID. */
  readonly workspaceId: string;
  /** Optional controlled compare scope (`"all" | "uncommitted" | "committed"`). */
  readonly scope?: ChangesCompareScope;
  /** Fired when user switches compare scope. */
  readonly onScopeChange?: (scope: ChangesCompareScope) => void;
  /** Fired when user opens a file diff from the Changed Files tree. */
  readonly onOpenFileDiff?: (target: {
    path: string;
    section: ChangeGroupId;
    pinned: boolean;
  }) => void;
  /** Fired when user presses the header button to open full-width Diff in the center dock. */
  readonly onOpenFullDiff?: () => void;
  /** Fired when user selects a commit row inside the bottom Commits drawer. */
  readonly onOpenCommitDiff?: (commit: CommitSummaryView) => void;
  /** Fired when user presses "Resolve with Agent" on merge conflicts. */
  readonly onRequestResolveConflicts?: (conflictPaths: readonly string[]) => void;
  /** Fired after a branch switch, commit, stage, unstage, or discard mutation. */
  readonly onGitChanged?: () => void;
  /** Optional handler to open the full Branch & Git panel from the header. */
  readonly onOpenBranchManager?: () => void;
  /** Optional handler to open a changed file in the editor from the context menu. */
  readonly onOpenFile?: (path: string) => void;
  /** Optional handler to add a changed file path mention to chat from the context menu. */
  readonly onAddToChat?: (path: string) => void;
  /** Optional custom commit drawer content (rendered inside a bounded `max-h-72` scroll region). */
  readonly renderCommitDrawer?: () => JSX.Element;
  /** Optional reduced-motion override for tests and previews. */
  readonly reducedMotion?: boolean;
  /** Optional stable test identifier. */
  readonly testID?: string;
  /** Optional layout classes. */
  readonly class?: string;
}

function baseName(relPath: string): string {
  const norm = normalizeGitRelPath(relPath);
  const idx = norm.lastIndexOf("/");
  return idx >= 0 ? norm.slice(idx + 1) : norm;
}

function statusGlyphMeta(file: Pick<ChangedFileNodeInput, "status" | "conflicted" | "untracked">): {
  glyph: string;
  textClass: string;
  boxClass: string;
} {
  if (file.conflicted) {
    return {
      glyph: "!",
      textClass: "text-destructive",
      boxClass: "border-destructive/60 bg-destructive/10",
    };
  }
  const s = file.status.toLowerCase();
  if (file.untracked || s === "added" || s === "add" || s === "untracked") {
    return {
      glyph: "+",
      textClass: "text-diff-add-foreground",
      boxClass: "border-diff-add-foreground/50 bg-diff-add-foreground/10",
    };
  }
  if (s === "deleted" || s === "delete" || s === "removed") {
    return {
      glyph: "−",
      textClass: "text-diff-remove-foreground",
      boxClass: "border-diff-remove-foreground/50 bg-diff-remove-foreground/10",
    };
  }
  if (s === "renamed" || s === "rename") {
    return {
      glyph: "R",
      textClass: "text-info",
      boxClass: "border-info/50 bg-info/10",
    };
  }
  return {
    glyph: "M",
    textClass: "text-warning",
    boxClass: "border-warning/50 bg-warning/10",
  };
}

interface StableFileRowFlags {
  readonly primaryGroup: "conflicts" | "staged" | "unstaged" | "untracked";
  readonly isStagedOnly: boolean;
  readonly showDiscard: boolean;
  readonly glyph: string;
  readonly textClass: string;
  readonly boxClass: string;
  readonly basename: string;
  readonly depth: number;
  readonly conflicted: boolean;
}

function serializeTreeEntries(entries: readonly TreeItem[]): string {
  const parts: string[] = [];
  const walk = (nodes: readonly TreeItem[]) => {
    for (const node of nodes) {
      parts.push(`${node.id}\0${node.label}`);
      if (node.children && node.children.length > 0) {
        parts.push("[");
        walk(node.children);
        parts.push("]");
      }
    }
  };
  walk(entries);
  return parts.join("|");
}

function computeFolderStatsMap(
  root: ChangedFilesTreeDirNode,
  stats: ReadonlyMap<string, { additions: number; deletions: number }>,
): Map<string, { additions: number; deletions: number }> {
  const map = new Map<string, { additions: number; deletions: number }>();
  const visit = (node: ChangedFilesTreeDirNode): { additions: number; deletions: number } => {
    let additions = 0;
    let deletions = 0;
    for (const child of node.children) {
      if (child.kind === "file") {
        const s = stats.get(normalizeDiffPath(child.file.path));
        if (s) {
          additions += s.additions;
          deletions += s.deletions;
        }
      } else {
        const sub = visit(child);
        additions += sub.additions;
        deletions += sub.deletions;
      }
    }
    const result = { additions, deletions };
    if (node.dirPath) {
      map.set(`dir:${node.dirPath}`, result);
    }
    return result;
  };
  visit(root);
  return map;
}

function scopeFromCompareOverride(
  override: ReturnType<typeof getDiffCompareOverride>,
): ChangesCompareScope {
  if (!override || override.mode === "working_tree") return "all";
  if (override.mode === "unstaged") return "uncommitted";
  if (override.mode === "staged") return "committed";
  return "all";
}

/**
 * Compact Paseo-parity right side-pane **Changes** surface (`~300px`):
 * - Branch switcher dropdown
 * - Compare scope (`All changes` / `Uncommitted` / `Committed`) + colored `+N` `-M` diff stats
 * - Changed Files tree opening diffs in the center dock (`onOpenFileDiff` / `onOpenFullDiff`)
 * - Bounded collapsible bottom `> Commits` drawer that never collapses to 0px off-screen
 */
export function ChangesSidePane(props: ChangesSidePaneProps): JSX.Element {
  const rootId = () => props.testID ?? "changes-side-pane";
  const reduced = () => Boolean(props.reducedMotion ?? reduceMotion());

  const loading = signal(false);
  const busyOp = signal<string | null>(null);
  const errorMsg = signal<string | null>(null);
  const branches = signal<readonly string[]>([]);
  const localScope = signal<ChangesCompareScope>(
    scopeFromCompareOverride(getDiffCompareOverride(props.workspaceId)),
  );
  const commitsOpen = signal(false);
  const commits = signal<CommitSummaryView[]>([]);
  const commitsLoading = signal(false);
  const commitMessage = signal("");
  const createBranchOpen = signal(false);
  const newBranchInput = signal("");
  const newBranchValidating = signal(false);
  const newBranchValid = signal<boolean | null>(null);
  const newBranchError = signal<string | null>(null);
  const collapsedDirIds = signal<ReadonlySet<string>>(new Set());
  let disposed = false;
  let contextSeq = 0;
  let branchCheckSeq = 0;
  let activeRefreshPromise: Promise<void> | null = null;
  let pendingRefresh: { includeStatic: boolean } | null = null;
  let branchCheckTimer: ReturnType<typeof setTimeout> | null = null;
  let pushRefreshTimer: ReturnType<typeof setTimeout> | null = null;

  cleanup(() => {
    disposed = true;
    contextSeq += 1;
    branchCheckSeq += 1;
    pendingRefresh = null;
    if (branchCheckTimer) {
      clearTimeout(branchCheckTimer);
      branchCheckTimer = null;
    }
    if (pushRefreshTimer) {
      clearTimeout(pushRefreshTimer);
      pushRefreshTimer = null;
    }
  });

  const activeScope = (): ChangesCompareScope =>
    props.scope ?? scopeFromCompareOverride(getDiffCompareOverride(props.workspaceId) ?? {
      mode: localScope() === "uncommitted" ? "unstaged" : localScope() === "committed" ? "staged" : "working_tree",
    });
  const checkoutStatus = computed(() =>
    parseCheckoutStatus(getGitStatus(props.serverId, props.cwd)),
  );
  const activeCompareKey = () => getActiveDiffCompareKey(props.workspaceId);
  const diffSnapshot = computed(() =>
    getGitDiff(props.serverId, props.cwd, activeCompareKey()) ??
    getGitDiff(props.serverId, props.cwd),
  );
  const diffStatsByPath = computed(() => {
    const map = new Map<string, { additions: number; deletions: number }>();
    const snap = diffSnapshot();
    if (!snap) return map;
    for (const entry of snap.entries) {
      map.set(normalizeDiffPath(entry.path), {
        additions: entry.additions,
        deletions: entry.deletions,
      });
    }
    return map;
  });

  const changedFileInputs = computed<ChangedFileNodeInput[]>(() => {
    const st = checkoutStatus();
    const merged = new Map<string, ChangedFileNodeInput>();
    for (const file of st.files) {
      const norm = normalizeGitRelPath(file.path);
      if (!norm) continue;
      const existing = merged.get(norm);
      if (existing) {
        merged.set(norm, {
          ...existing,
          staged: existing.staged || file.staged,
          unstaged: existing.unstaged || file.unstaged,
          untracked: existing.untracked || file.untracked,
          conflicted: existing.conflicted || file.conflicted,
        });
      } else {
        merged.set(norm, {
          path: norm,
          status: file.status,
          staged: file.staged,
          unstaged: file.unstaged,
          untracked: file.untracked,
          conflicted: file.conflicted,
          additions: 0,
          deletions: 0,
        });
      }
    }
    return Array.from(merged.values());
  });

  const compressedTree = computed(() =>
    compressSingleChildChains(buildChangedFilesTree(changedFileInputs())),
  );
  let prevTreeSig = "";
  let prevTreeEntries: TreeItem[] = [];
  const changeTreeItems = computed(() => {
    const next = changedFilesTreeToEntries(compressedTree());
    const sig = serializeTreeEntries(next);
    if (sig === prevTreeSig) return prevTreeEntries;
    prevTreeSig = sig;
    prevTreeEntries = next;
    return next;
  });
  const changeTreeIndex = computed(() =>
    indexChangedFilesTree(compressedTree()),
  );
  let prevFlagsSig = "";
  let prevFlagsMap = new Map<string, StableFileRowFlags>();
  const stableFileFlagsByPath = computed(() => {
    const next = new Map<string, StableFileRowFlags>();
    const sigParts: string[] = [];
    for (const row of changeTreeIndex().values()) {
      if (row.kind !== "file") continue;
      const file = row.file;
      const badge = statusGlyphMeta(file);
      const isStagedOnly =
        file.staged && !file.unstaged && !file.untracked && !file.conflicted;
      const flags: StableFileRowFlags = {
        primaryGroup: row.primaryGroup,
        isStagedOnly,
        showDiscard: !isStagedOnly && !file.conflicted,
        glyph: badge.glyph,
        textClass: badge.textClass,
        boxClass: badge.boxClass,
        basename: row.basename,
        depth: row.depth,
        conflicted: file.conflicted,
      };
      next.set(file.path, flags);
      sigParts.push(
        `${file.path}:${flags.primaryGroup}:${isStagedOnly ? 1 : 0}:${flags.showDiscard ? 1 : 0}:${flags.glyph}:${flags.depth}:${flags.conflicted ? 1 : 0}:${flags.basename}`,
      );
    }
    sigParts.sort();
    const sig = sigParts.join("|");
    if (sig === prevFlagsSig) return prevFlagsMap;
    prevFlagsSig = sig;
    prevFlagsMap = next;
    return next;
  });
  const folderStatsByDirId = computed(() =>
    computeFolderStatsMap(compressedTree(), diffStatsByPath()),
  );
  let prevExpandedSig = "";
  let prevExpandedIds: string[] = [];
  const expandedDirIds = computed(() => {
    const collapsed = collapsedDirIds();
    const next = collectChangedDirIds(compressedTree()).filter((id) => !collapsed.has(id));
    const sig = next.join("|");
    if (sig === prevExpandedSig) return prevExpandedIds;
    prevExpandedSig = sig;
    prevExpandedIds = next;
    return next;
  });

  const totals = computed(() => {
    const st = checkoutStatus();
    const snap = diffSnapshot();
    if (snap) {
      const sum = computeSnapshotTotals(snap);
      return { added: sum.added, deleted: sum.deleted, count: st.files.length || sum.files };
    }
    return { added: 0, deleted: 0, count: st.files.length };
  });

  const diffCompareParam = (scope: ChangesCompareScope) => {
    if (scope === "uncommitted") return { mode: "unstaged" };
    if (scope === "committed") return { mode: "staged" };
    return { mode: "working_tree" };
  };

  const consumePendingRefresh = (): { includeStatic: boolean } | null => {
    const next = pendingRefresh;
    pendingRefresh = null;
    return next;
  };

  const refreshData = (includeStatic = true): Promise<void> => {
    if (!props.hostId || !props.cwd || disposed) return Promise.resolve();
    const needStatic =
      includeStatic || commits().length === 0 || branches().length === 0;
    if (activeRefreshPromise) {
      pendingRefresh = {
        includeStatic: Boolean(pendingRefresh?.includeStatic || needStatic),
      };
      return activeRefreshPromise;
    }

    const runLoop = async (initialStatic: boolean): Promise<void> => {
      loading.set(true);
      errorMsg.set(null);
      let fetchStatic = initialStatic;
      try {
        while (!disposed) {
          pendingRefresh = null;
          const seq = contextSeq;
          const stale = () => disposed || seq !== contextSeq;
          const scope = activeScope();
          const compareKey = getActiveDiffCompareKey(props.workspaceId);
          const prevStatus = checkoutStatus();
          const prevRawStatus = getGitStatus(props.serverId, props.cwd);
          const prevHeadSha =
            typeof prevRawStatus?.headSha === "string" ? prevRawStatus.headSha : null;
          let api: ReturnType<typeof HostRuntime.getApi> | null = null;
          try {
            api = HostRuntime.getApi(props.hostId);
            const [nextStatus, diffSnap] = await Promise.all([
              refreshCheckoutChanges(props.hostId, props.serverId, props.cwd, stale),
              api.checkoutDiffGet(props.cwd, diffCompareParam(scope)).catch(() => null),
            ]);
            if (!stale()) {
              if (diffSnap) {
                setGitDiff(props.serverId, props.cwd, diffSnap, compareKey);
              }
              const nextRawStatus = getGitStatus(props.serverId, props.cwd);
              const nextHeadSha =
                typeof nextRawStatus?.headSha === "string" ? nextRawStatus.headSha : null;
              const headOrBranchChanged =
                nextStatus.branch !== prevStatus.branch ||
                nextHeadSha !== prevHeadSha;
              const shouldFetchStatic =
                fetchStatic ||
                headOrBranchChanged ||
                commits().length === 0 ||
                branches().length === 0;
              if (shouldFetchStatic) {
                const [branchRaw, commitList] = await Promise.all([
                  api.listBranchSuggestions(props.cwd, null).catch(() => null),
                  listExplorerCommits(props.hostId, props.cwd).catch(
                    () => [] as CommitSummaryView[],
                  ),
                ]);
                if (!stale()) {
                  if (branchRaw) {
                    branches.set(parseBranchSuggestions(branchRaw).branches);
                  }
                  commits.set(commitList);
                }
              }
            }
          } catch (err) {
            if (!stale()) errorMsg.set(String(err));
          } finally {
            api?.dispose();
          }
          const next = consumePendingRefresh();
          if (!next || disposed) break;
          fetchStatic = next.includeStatic;
        }
      } finally {
        activeRefreshPromise = null;
        if (!disposed) loading.set(false);
      }
    };

    activeRefreshPromise = runLoop(needStatic);
    return activeRefreshPromise;
  };

  effect(() => {
    const scope = props.scope;
    if (!scope) return;
    queueMicrotask(() => {
      if (!disposed) {
        localScope.set(scope);
        setActiveDiffScope(props.workspaceId, scope);
      }
    });
  });

  effect(() => {
    const _h = props.hostId;
    const _s = props.serverId;
    const _c = props.cwd;
    const _w = props.workspaceId;
    contextSeq += 1;
    if (!_h || !_c) return;
    let cancelled = false;
    queueMicrotask(() => {
      if (!cancelled) void refreshData(true);
    });
    const stopCheckoutSub = subscribeCheckoutChanges((evt) => {
      if (disposed || cancelled) return;
      if (evt.hostId !== _h) return;
      const matchesWs = Boolean(evt.workspaceId && evt.workspaceId === _w);
      const matchesCwd = Boolean(
        evt.cwd && normalizeSurfaceCwd(evt.cwd) === normalizeSurfaceCwd(_c),
      );
      if (!matchesWs && !matchesCwd) return;
      if (pushRefreshTimer) clearTimeout(pushRefreshTimer);
      pushRefreshTimer = setTimeout(() => {
        pushRefreshTimer = null;
        if (!disposed && !cancelled) void refreshData(false);
      }, 40);
    });
    return () => {
      cancelled = true;
      stopCheckoutSub();
    };
  });

  const validateQuickBranch = (rawName: string) => {
    if (branchCheckTimer) {
      clearTimeout(branchCheckTimer);
      branchCheckTimer = null;
    }
    const trimmed = rawName.trim();
    const seq = ++branchCheckSeq;
    if (!trimmed) {
      newBranchValidating.set(false);
      newBranchValid.set(null);
      newBranchError.set(null);
      return;
    }
    if (branches().includes(trimmed)) {
      newBranchValidating.set(false);
      newBranchValid.set(false);
      newBranchError.set(t("newWorkspace.baseRefCheckedOutWarning", { ref: trimmed }));
      return;
    }
    newBranchValidating.set(true);
    branchCheckTimer = setTimeout(() => {
      branchCheckTimer = null;
      if (disposed || seq !== branchCheckSeq) return;
      let api: ReturnType<typeof HostRuntime.getApi> | null = null;
      try {
        api = HostRuntime.getApi(props.hostId);
        const apiRef = api;
        void apiRef
          .validateBranch(props.cwd, trimmed)
          .then((res) => {
            if (disposed || seq !== branchCheckSeq) return;
            newBranchValid.set(Boolean(res.valid));
            newBranchError.set(
              res.valid
                ? null
                : t("editorPanel.branchSwitcher.invalidBranch", { reason: trimmed }),
            );
          })
          .catch((err) => {
            if (disposed || seq !== branchCheckSeq) return;
            newBranchValid.set(false);
            newBranchError.set(String(err));
          })
          .finally(() => {
            apiRef.dispose();
            if (!disposed && seq === branchCheckSeq) {
              newBranchValidating.set(false);
            }
          });
      } catch {
        api?.dispose();
        if (!disposed && seq === branchCheckSeq) {
          newBranchValidating.set(false);
        }
      }
    }, 160);
  };

  const handleCreateQuickBranch = async (): Promise<void> => {
    const target = newBranchInput().trim();
    if (!target || busyOp() || newBranchValid() === false) return;
    busyOp.set("branch");
    errorMsg.set(null);
    let api: ReturnType<typeof HostRuntime.getApi> | null = null;
    try {
      api = HostRuntime.getApi(props.hostId);
      const check = await api.validateBranch(props.cwd, target);
      if (!check.valid) {
        newBranchValid.set(false);
        newBranchError.set(
          t("editorPanel.branchSwitcher.invalidBranch", { reason: target }),
        );
        return;
      }
      await api.checkoutSwitchBranch(props.cwd, target);
      createBranchOpen.set(false);
      newBranchInput.set("");
      newBranchValid.set(null);
      newBranchError.set(null);
      await refreshData();
      props.onGitChanged?.();
    } catch (err) {
      errorMsg.set(String(err));
    } finally {
      api?.dispose();
      busyOp.set(null);
    }
  };

  const handleSwitchBranch = async (branchName: string): Promise<void> => {
    const target = branchName.trim();
    if (!target || busyOp()) return;
    busyOp.set("branch");
    errorMsg.set(null);
    let api: ReturnType<typeof HostRuntime.getApi> | null = null;
    try {
      api = HostRuntime.getApi(props.hostId);
      await api.checkoutSwitchBranch(props.cwd, target);
      await refreshData();
      props.onGitChanged?.();
    } catch (err) {
      errorMsg.set(String(err));
    } finally {
      api?.dispose();
      busyOp.set(null);
    }
  };

  const handleQuickCommit = async (): Promise<void> => {
    const msg = commitMessage().trim();
    if (busyOp()) return;
    busyOp.set("commit");
    errorMsg.set(null);
    let api: ReturnType<typeof HostRuntime.getApi> | null = null;
    try {
      api = HostRuntime.getApi(props.hostId);
      await api.checkoutCommit(props.cwd, msg || null, true);
      commitMessage.set("");
      commitsLoading.set(true);
      await refreshData();
      props.onGitChanged?.();
    } catch (err) {
      errorMsg.set(String(err));
    } finally {
      api?.dispose();
      commitsLoading.set(false);
      busyOp.set(null);
    }
  };

  const handleStage = async (relPath: string) => {
    const norm = normalizeGitRelPath(relPath);
    busyOp.set(norm);
    errorMsg.set(null);
    try {
      try {
        await stageExplorerPaths(props.hostId, props.serverId, props.cwd, [norm]);
      } finally {
        busyOp.set(null);
      }
      await refreshData(false);
      props.onGitChanged?.();
    } catch (err) {
      errorMsg.set(String(err));
    }
  };

  const handleUnstage = async (relPath: string) => {
    const norm = normalizeGitRelPath(relPath);
    busyOp.set(norm);
    errorMsg.set(null);
    try {
      try {
        await unstageExplorerPaths(props.hostId, props.serverId, props.cwd, [norm]);
      } finally {
        busyOp.set(null);
      }
      await refreshData(false);
      props.onGitChanged?.();
    } catch (err) {
      errorMsg.set(String(err));
    }
  };

  const handleDiscard = async (relPath: string) => {
    const norm = normalizeGitRelPath(relPath);
    const name = baseName(norm) || norm;
    const result = await AlertDialog.show({
      title: t("explorer.dialogs.discardTitle", { name }),
      description: t("explorer.dialogs.discardMessage", { path: norm }),
      actions: [
        { id: "cancel", label: t("explorer.dialogs.cancel"), role: "cancel" },
        { id: "discard", label: t("explorer.dialogs.discardConfirm"), role: "destructive" },
      ],
    });
    if (result.action !== "discard") return;
    busyOp.set(norm);
    errorMsg.set(null);
    try {
      try {
        await discardExplorerPaths(props.hostId, props.serverId, props.cwd, [norm]);
      } finally {
        busyOp.set(null);
      }
      await refreshData(false);
      props.onGitChanged?.();
    } catch (err) {
      errorMsg.set(String(err));
    }
  };

  const renderChangeRow = (entry: TreeEntry): JSX.Element => {
    const initialRow = changeTreeIndex().get(entry.id);
    if (!initialRow) {
      return <Text class="text-xs text-foreground">{entry.label}</Text>;
    }

    if (initialRow.kind === "folder") {
      return (
        <View
          testID={`${rootId()}-folder-${initialRow.dirPath}`}
          class="flex-1 flex-row items-center justify-between gap-2 pr-1"
          style={{ paddingLeft: initialRow.depth * 12 }}
        >
          <View class="min-w-0 flex-1 flex-row items-center gap-1">
            <View
              class="shrink-0 items-center justify-center transition-transform duration-120 group-aria-expanded:rotate-90"
              style={{ width: 14, height: 14 }}
            >
              <Icon name="chevron-right" size="xs" tone="muted-foreground" />
            </View>
            <Text class="min-w-0 flex-1 truncate text-xs text-muted-foreground">
              {initialRow.displayName}
            </Text>
          </View>
          {() => {
            const cur = folderStatsByDirId().get(entry.id);
            if (!cur || (cur.additions === 0 && cur.deletions === 0)) {
              return null;
            }
            return (
              <View class="shrink-0 flex-row items-center gap-1">
                <Text class="font-mono text-xs text-diff-add-foreground tabular-nums">
                  {`+${cur.additions}`}
                </Text>
                <Text class="font-mono text-xs text-diff-remove-foreground tabular-nums">
                  {`−${cur.deletions}`}
                </Text>
              </View>
            );
          }}
        </View>
      );
    }

    const relPath = initialRow.file.path;
    const normDiffKey = normalizeDiffPath(relPath);
    const initialBadge = statusGlyphMeta(initialRow.file);
    const initialStagedOnly =
      initialRow.file.staged &&
      !initialRow.file.unstaged &&
      !initialRow.file.untracked &&
      !initialRow.file.conflicted;
    const initialFlags: StableFileRowFlags = {
      primaryGroup: initialRow.primaryGroup,
      isStagedOnly: initialStagedOnly,
      showDiscard: !initialStagedOnly && !initialRow.file.conflicted,
      glyph: initialBadge.glyph,
      textClass: initialBadge.textClass,
      boxClass: initialBadge.boxClass,
      basename: initialRow.basename,
      depth: initialRow.depth,
      conflicted: initialRow.file.conflicted,
    };
    const liveFlags = () => stableFileFlagsByPath().get(relPath) ?? initialFlags;

    const handleUnstageClick = () => void handleUnstage(relPath);
    const handleStageClick = () => void handleStage(relPath);
    const handleDiscardClick = () => void handleDiscard(relPath);

    return (
      <View class="group relative flex-1 flex-row items-center">
        <ContextMenu
          class="min-w-0 flex-1"
          trigger={
            <View class="min-w-0 flex-1">
              {() => {
                const cur = liveFlags();
                const group = cur.primaryGroup;
                const inner = () => (
                  <>
                    <View class="min-w-0 flex-1 flex-row items-center gap-1.5">
                      <FileIcon fileName={cur.basename} size="sm" />
                      <Text class="min-w-0 flex-1 truncate text-xs text-foreground">
                        {cur.basename}
                      </Text>
                    </View>
                    <View class="shrink-0 flex-row items-center gap-1">
                      {() => {
                        const st = diffStatsByPath().get(normDiffKey);
                        const added = st?.additions ?? 0;
                        const deleted = st?.deletions ?? 0;
                        return (
                          <View class="flex-row items-center gap-1">
                            <Text class="font-mono text-xs text-diff-add-foreground tabular-nums">
                              {`+${added}`}
                            </Text>
                            <Text class="font-mono text-xs text-diff-remove-foreground tabular-nums">
                              {`−${deleted}`}
                            </Text>
                          </View>
                        );
                      }}
                      <View
                        class={`size-3.5 items-center justify-center rounded-sm border ${cur.boxClass}`}
                      >
                        <Text class={`font-mono text-[9px] font-semibold leading-none ${cur.textClass}`}>
                          {cur.glyph}
                        </Text>
                      </View>
                    </View>
                  </>
                );
                const rowClass = "flex-1 flex-row items-center justify-between gap-1.5 pr-1";
                const rowStyle = { paddingLeft: cur.depth * 12 + 12 };
                if (group === "conflicts") {
                  return (
                    <View testID={`${rootId()}-row-conflicts-${relPath}`} class={rowClass} style={rowStyle}>
                      {inner()}
                    </View>
                  );
                }
                if (group === "staged") {
                  return (
                    <View testID={`${rootId()}-row-staged-${relPath}`} class={rowClass} style={rowStyle}>
                      {inner()}
                    </View>
                  );
                }
                if (group === "unstaged") {
                  return (
                    <View testID={`${rootId()}-row-unstaged-${relPath}`} class={rowClass} style={rowStyle}>
                      {inner()}
                    </View>
                  );
                }
                return (
                  <View testID={`${rootId()}-row-untracked-${relPath}`} class={rowClass} style={rowStyle}>
                    {inner()}
                  </View>
                );
              }}
            </View>
          }
        >
          {() => {
            const cur = liveFlags();
            const group = cur.primaryGroup;
            return (
              <>
                <MenuItem
                  icon="file-diff"
                  onSelect={() => {
                    setDiffFocusTarget(props.workspaceId, {
                      path: relPath,
                      section: group === "conflicts" ? "unstaged" : group,
                      nonce: Date.now(),
                    });
                    props.onOpenFileDiff?.({ path: relPath, section: group, pinned: true });
                  }}
                >
                  {t("workspace.git.diff.openDiffTab")}
                </MenuItem>
                {props.onOpenFile ? (
                  <MenuItem icon="file" onSelect={() => props.onOpenFile?.(relPath)}>
                    {t("workspace.fileActions.openFile")}
                  </MenuItem>
                ) : null}
                {props.onAddToChat ? (
                  <MenuItem icon="send" onSelect={() => props.onAddToChat?.(relPath)}>
                    {t("workspace.fileActions.addToChat")}
                  </MenuItem>
                ) : null}
                <MenuSeparator />
                {cur.isStagedOnly ? (
                  <MenuItem icon="minus" onSelect={handleUnstageClick}>
                    {t("explorer.changes.unstage")}
                  </MenuItem>
                ) : (
                  <MenuItem icon="plus" onSelect={handleStageClick}>
                    {t("explorer.changes.stage")}
                  </MenuItem>
                )}
                {cur.showDiscard ? (
                  <MenuItem
                    icon="trash"
                    destructive
                    onSelect={handleDiscardClick}
                  >
                    {t("explorer.changes.discard")}
                  </MenuItem>
                ) : null}
                <MenuSeparator />
                <MenuItem
                  icon="copy"
                  onSelect={() => void Clipboard.writeText(relPath).catch(() => {})}
                >
                  {t("workspace.fileActions.copyRelativePath")}
                </MenuItem>
              </>
            );
          }}
        </ContextMenu>
        <View class="absolute right-0.5 flex-row items-center rounded bg-sidebar pl-1 opacity-0 group-hover:opacity-100 focus-within:opacity-100 group-selected:opacity-100">
          {() => {
            const cur = liveFlags();
            return (
              <>
                {cur.isStagedOnly ? (
                  <IconButton
                    testID={`${rootId()}-unstage-${relPath}`}
                    icon="minus"
                    size="sm"
                    variant="ghost"
                    disabled={busyOp() === relPath}
                    accessibilityLabel={`${t("explorer.changes.unstage")} ${relPath}`}
                    onPress={handleUnstageClick}
                  />
                ) : (
                  <IconButton
                    testID={`${rootId()}-stage-${relPath}`}
                    icon="plus"
                    size="sm"
                    variant="ghost"
                    disabled={busyOp() === relPath}
                    accessibilityLabel={`${t("explorer.changes.stage")} ${relPath}`}
                    onPress={handleStageClick}
                  />
                )}
                {cur.showDiscard ? (
                  <IconButton
                    testID={`${rootId()}-discard-${relPath}`}
                    icon="trash"
                    size="sm"
                    variant="ghost"
                    disabled={busyOp() === relPath}
                    accessibilityLabel={`${t("explorer.changes.discard")} ${relPath}`}
                    onPress={handleDiscardClick}
                  />
                ) : null}
              </>
            );
          }}
        </View>
      </View>
    );
  };

  return (
    <View
      testID={rootId()}
      class={`min-h-0 flex-1 bg-sidebar ${props.class ?? ""}`}
    >
      {/* Row 1: Lightweight Paseo branch trigger (`main v`) + quick create branch */}
      <View class="flex-row items-center justify-between gap-1 px-2.5 pt-2 pb-1">
        {() => {
          const st = checkoutStatus();
          const current = st.branch ?? t("workspace.git.branch.detached");
          const options = Array.from(
            new Set([current, ...branches()].filter(Boolean)),
          ).map((b) => ({ value: b, title: b }));
          return (
            <Select
              testID={`${rootId()}-branch-select`}
              variant="ghost"
              size="sm"
              searchable
              value={current}
              items={options}
              disabled={Boolean(busyOp())}
              accessibilityLabel={t("editorPanel.branchSwitcher.switchAction")}
              class="min-w-0 max-w-full shrink"
              onChange={({ value }) => {
                if (value && value !== st.branch) {
                  void handleSwitchBranch(value);
                }
              }}
            />
          );
        }}
        <View class="shrink-0 flex-row items-center gap-0.5">
          <IconButton
            testID={`${rootId()}-new-branch-btn`}
            icon="plus"
            size="sm"
            variant={createBranchOpen() ? "secondary" : "ghost"}
            disabled={Boolean(busyOp())}
            accessibilityLabel={t("git.newBranch")}
            onPress={() => {
              createBranchOpen.update((v) => !v);
              if (!createBranchOpen()) {
                newBranchInput.set("");
                newBranchValid.set(null);
                newBranchError.set(null);
              }
            }}
          />
          {props.onOpenBranchManager ? (
            <IconButton
              testID={`${rootId()}-open-branches-btn`}
              icon="more-horizontal"
              size="sm"
              variant="ghost"
              accessibilityLabel={t("git.switchBranch")}
              onPress={() => props.onOpenBranchManager?.()}
            />
          ) : null}
        </View>
      </View>

      {() =>
        createBranchOpen() ? (
          <View
            testID={`${rootId()}-create-branch-bar`}
            class="gap-1.5 border-b border-border bg-surface-1 px-2.5 py-2"
          >
            <View class="flex-row items-center gap-1.5">
              <Input
                testID={`${rootId()}-new-branch-input`}
                size="sm"
                invalid={newBranchValid() === false}
                value={newBranchInput()}
                placeholder={t("editorPanel.branchSwitcher.createPlaceholder")}
                accessibilityLabel={t("git.newBranch")}
                class="min-w-0 flex-1"
                onChange={({ value }) => {
                  newBranchInput.set(value);
                  validateQuickBranch(value);
                }}
                onSubmit={() => void handleCreateQuickBranch()}
              />
              <Button
                testID={`${rootId()}-new-branch-submit`}
                variant="primary"
                size="sm"
                disabled={
                  !newBranchInput().trim() ||
                  newBranchValid() === false ||
                  newBranchValidating() ||
                  Boolean(busyOp())
                }
                loading={busyOp() === "branch"}
                onPress={() => void handleCreateQuickBranch()}
              >
                {t("editorPanel.branchSwitcher.createButton")}
              </Button>
              <IconButton
                testID={`${rootId()}-new-branch-cancel`}
                icon="x"
                size="sm"
                variant="ghost"
                accessibilityLabel={t("explorer.dialogs.cancel")}
                onPress={() => {
                  createBranchOpen.set(false);
                  newBranchInput.set("");
                  newBranchValid.set(null);
                  newBranchError.set(null);
                }}
              />
            </View>
            {newBranchValidating() ? (
              <Text
                testID={`${rootId()}-new-branch-validation`}
                class="text-xs text-muted-foreground"
              >
                {t("editorPanel.branchSwitcher.validating")}
              </Text>
            ) : newBranchError() ? (
              <Text
                testID={`${rootId()}-new-branch-validation`}
                role="alert"
                class="text-xs text-destructive"
              >
                {newBranchError()}
              </Text>
            ) : null}
          </View>
        ) : null
      }

      {/* Row 2: Borderless Paseo scope trigger + colored +N -M stats + Refresh & Open-diff */}
      <View class="flex-row items-center justify-between gap-1.5 border-b border-border px-2.5 pb-1.5">
        <View class="min-w-0 flex-1 flex-row items-center gap-1.5">
          <Select
            testID={`${rootId()}-scope-select`}
            variant="ghost"
            size="sm"
            value={activeScope()}
            accessibilityLabel={t("workspace.git.diff.diffMode")}
            items={[
              { value: "all", title: t("workspace.git.diff.all") },
              { value: "uncommitted", title: t("workspace.git.diff.uncommitted") },
              { value: "committed", title: t("workspace.git.diff.committed") },
            ]}
            class="shrink-0"
            onChange={({ value }) => {
              if (value === "all" || value === "uncommitted" || value === "committed") {
                localScope.set(value);
                setActiveDiffScope(props.workspaceId, value);
                props.onScopeChange?.(value);
                void refreshData();
              }
            }}
          />
          {() => {
            const sum = totals();
            if (sum.count === 0) return null;
            return (
              <View
                testID={`${rootId()}-diff-stats`}
                class="shrink-0 flex-row items-center gap-1"
              >
                <Text class="font-mono text-xs text-diff-add-foreground tabular-nums">
                  {`+${sum.added}`}
                </Text>
                <Text class="font-mono text-xs text-diff-remove-foreground tabular-nums">
                  {`−${sum.deleted}`}
                </Text>
              </View>
            );
          }}
        </View>
        <View class="shrink-0 flex-row items-center gap-0.5">
          <IconButton
            testID={`${rootId()}-refresh-btn`}
            icon="rotate-cw"
            size="sm"
            variant="ghost"
            disabled={loading()}
            accessibilityLabel={t("workspace.git.diff.refresh")}
            onPress={() => void refreshData()}
          />
          {props.onOpenFullDiff ? (
            <IconButton
              testID={`${rootId()}-open-diff-btn`}
              icon="columns-2"
              size="sm"
              variant="ghost"
              accessibilityLabel={t("workspace.git.diff.openDiffTab")}
              onPress={() => props.onOpenFullDiff?.()}
            />
          ) : null}
        </View>
      </View>

      {/* Inline error notice with retry & dismiss */}
      {() =>
        errorMsg() ? (
          <View
            testID={`${rootId()}-error-banner`}
            role="alert"
            class="flex-row items-center justify-between gap-2 border-b border-border bg-destructive/10 px-2.5 py-1.5"
          >
            <Text class="min-w-0 flex-1 text-xs text-destructive">{errorMsg()}</Text>
            <View class="shrink-0 flex-row items-center gap-1">
              <Button
                testID={`${rootId()}-error-retry-btn`}
                size="sm"
                variant="ghost"
                onPress={() => void refreshData()}
              >
                {t("explorer.retry")}
              </Button>
              <IconButton
                testID={`${rootId()}-error-dismiss-btn`}
                icon="x"
                size="sm"
                variant="ghost"
                accessibilityLabel={t("ui.dismiss")}
                onPress={() => errorMsg.set(null)}
              />
            </View>
          </View>
        ) : null
      }

      {/* Changed Files Tree */}
      <View class="min-h-0 flex-1 p-1.5">
        {() =>
          checkoutStatus().hasConflicts ? (
            <Surface
              testID={`${rootId()}-conflict-banner`}
              variant="muted"
              class="mb-1.5 gap-1.5 border border-destructive/50 bg-destructive/10 p-2"
            >
              <Text class="text-xs font-semibold text-destructive">
                {t("explorer.changes.conflictBanner", {
                  count: checkoutStatus().conflictFiles.length,
                })}
              </Text>
              {props.onRequestResolveConflicts ? (
                <Button
                  testID={`${rootId()}-resolve-conflicts-btn`}
                  variant="destructive"
                  size="sm"
                  onPress={() =>
                    props.onRequestResolveConflicts?.([
                      ...checkoutStatus().conflictFiles,
                    ])
                  }
                >
                  {t("explorer.changes.resolveWithAgent")}
                </Button>
              ) : null}
            </Surface>
          ) : null
        }

        <Tree
          testID={`${rootId()}-tree`}
          class="flex-1"
          reveal={false}
          items={changeTreeItems()}
          expanded={expandedDirIds()}
          showFileIcons={false}
          reducedMotion={reduced()}
          accessibilityLabel={t("explorer.changes.treeLabel")}
          emptyTitle={t("explorer.changes.emptyTitle")}
          renderItem={renderChangeRow}
          onExpandedChange={({ expanded }) => {
            const nextExpanded = new Set(expanded);
            const allDirs = collectChangedDirIds(compressedTree());
            const nextCollapsed = new Set<string>();
            for (const id of allDirs) {
              if (!nextExpanded.has(id)) nextCollapsed.add(id);
            }
            collapsedDirIds.set(nextCollapsed);
          }}
          onItemPress={({ id }) => {
            const row = changeTreeIndex().get(id);
            if (!row) return;
            if (row.kind === "folder") {
              collapsedDirIds.update((prev) => {
                const next = new Set(prev);
                if (next.has(row.id)) next.delete(row.id);
                else next.add(row.id);
                return next;
              });
              return;
            }
            const normPath = row.file.path;
            const grp = resolvePrimaryChangeGroup(row.file);
            setDiffFocusTarget(props.workspaceId, {
              path: normPath,
              section: grp === "conflicts" ? "unstaged" : grp,
              nonce: Date.now(),
            });
            props.onOpenFileDiff?.({
              path: normPath,
              section: grp,
              pinned: false,
            });
          }}
          onAction={({ id }) => {
            const row = changeTreeIndex().get(id);
            if (!row || row.kind !== "file") return;
            const normPath = row.file.path;
            const grp = resolvePrimaryChangeGroup(row.file);
            setDiffFocusTarget(props.workspaceId, {
              path: normPath,
              section: grp === "conflicts" ? "unstaged" : grp,
              nonce: Date.now(),
            });
            props.onOpenFileDiff?.({
              path: normPath,
              section: grp,
              pinned: true,
            });
          }}
        />
      </View>

      {/* Collapsible bounded bottom `> Commits [N]` drawer */}
      <View class="shrink-0 border-t border-border bg-card">
        <Button
          testID="side-pane-commit-toggle"
          variant="ghost"
          size="sm"
          reducedMotion={reduced()}
          class="w-full justify-between px-2.5 py-1.5"
          onPress={() => commitsOpen.update((v) => !v)}
        >
          {() => (
            <View class="flex-1 flex-row items-center justify-between">
              <View class="flex-row items-center gap-1.5">
                <Icon
                  name={commitsOpen() ? "chevron-down" : "chevron-right"}
                  size="xs"
                  tone="muted-foreground"
                />
                <Text class="text-xs font-medium text-foreground">
                  {t("workspace.git.diff.commits.title")}
                </Text>
                {commits().length > 0 ? (
                  <Badge variant="secondary" size="sm">
                    {String(commits().length)}
                  </Badge>
                ) : null}
              </View>
            </View>
          )}
        </Button>

        {() => {
          if (!commitsOpen()) return null;
          return (
            <View
              testID="side-pane-commit-drawer"
              class="max-h-72 border-t border-border bg-surface-1"
            >
              <Scroll class="max-h-72 p-2">
                {props.renderCommitDrawer ? (
                  props.renderCommitDrawer()
                ) : (
                  <View class="gap-2">
                    <View class="flex-row items-center gap-1.5">
                      <Input
                        testID={`${rootId()}-commit-input`}
                        size="sm"
                        value={commitMessage()}
                        placeholder={t("editorPanel.branchSwitcher.commitPlaceholder")}
                        class="min-w-0 flex-1"
                        onChange={({ value }) => commitMessage.set(value)}
                      />
                      <Button
                        testID={`${rootId()}-commit-submit-btn`}
                        variant="primary"
                        size="sm"
                        loading={busyOp() === "commit" || commitsLoading()}
                        disabled={Boolean(busyOp()) || totals().count === 0}
                        onPress={() => void handleQuickCommit()}
                      >
                        {t("workspace.git.actions.commit.label")}
                      </Button>
                    </View>
                    {() =>
                      commits().length === 0 ? (
                        <Empty
                          testID={`${rootId()}-commits-empty`}
                          title={t("workspace.git.diff.commits.empty")}
                        />
                      ) : (
                        <View class="gap-1">
                          {commits().slice(0, 12).map((commit) => (
                            <Button
                              testID={`${rootId()}-commit-${commit.shortSha}`}
                              variant="ghost"
                              size="sm"
                              class="w-full justify-start px-1.5 py-1"
                              onPress={() => props.onOpenCommitDiff?.(commit)}
                            >
                              <View class="min-w-0 flex-1 flex-row items-center justify-between gap-2">
                                <View class="min-w-0 flex-1 flex-row items-center gap-1.5">
                                  <View class="size-2 shrink-0 rounded-full bg-primary" />
                                  <Text class="shrink-0 font-mono text-xs text-muted-foreground tabular-nums">
                                    {commit.shortSha}
                                  </Text>
                                  <Text class="min-w-0 flex-1 truncate text-xs text-foreground">
                                    {commit.subject}
                                  </Text>
                                </View>
                                <Text class="shrink-0 text-xs text-muted-foreground tabular-nums">
                                  {formatRelativeCommitTime(commit.committedAt)}
                                </Text>
                              </View>
                            </Button>
                          ))}
                        </View>
                      )
                    }
                  </View>
                )}
              </Scroll>
            </View>
          );
        }}
      </View>
    </View>
  );
}
